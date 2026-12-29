#!/bin/sh
# The MySQL source against real servers: MariaDB, MySQL 8.4 and MySQL 8.0, each with its own logins, with
# and without TLS, through freemix-data-probe. A relay in front of each server also stalls, cuts and lies.
# Three runs of every server by default. Runs as root on a throwaway machine.
# Outside its work folder it changes a folder in /tmp, /etc/hosts, the system's certificate authorities and addresses on the loopback interface, and puts it back at its end.
. tools/e2e/data_lib.sh
want_root "on a throwaway machine, for /etc/hosts, the certificate authorities and addresses"
sql_need
build_probe
ROOTS=/etc/ssl/certs/ca-certificates.crt
cp /etc/hosts "$FM_WORK/hosts.kept"
cp "$ROOTS" "$FM_WORK/roots.kept"
SHARED="$(mktemp -d /tmp/data-mysql.XXXXXX)"
chmod 755 "$SHARED"
restore() {
    code=$?
    trap - EXIT INT TERM
    end_own "$FM_WORK" "${PROBE##*/}"
    pkill -KILL -f "datadir=$SHARED/" 2>/dev/null || true
    cat "$FM_WORK/hosts.kept" >/etc/hosts
    give_back
    cat "$FM_WORK/roots.kept" >"$ROOTS"
    rm -rf "$SHARED"
    exit "$code"
}
trap restore EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
sql_unpack "$SHARED/sql"
borrow_address "$LAN_ADDR" || fail "the loopback interface takes no second address"
echo "$LAN_ADDR db.example.test" >>/etc/hosts
(
    cd "$SHARED"
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Data MySQL ca" -keyout ca.key -out ca.crt 2>/dev/null
    openssl req -newkey rsa:2048 -nodes -subj "/CN=db.example.test" -keyout leaf.key -out leaf.csr 2>/dev/null
    printf 'subjectAltName=DNS:db.example.test\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >ext
    openssl x509 -req -in leaf.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -extfile ext -out leaf.crt 2>/dev/null
    chown nobody leaf.key leaf.crt
)
cat "$SHARED/ca.crt" >>"$ROOTS"
runs="${FM_DATA_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    port=3400
    for kind in ${FM_SQL:-mariadb mysql84 mysql80}; do
        port=$((port + 10))
        mkdir -p "$FM_WORK/run-$n-$kind"
        rm -rf "$SHARED/$kind"
        sql_run "$kind" "$SHARED/$kind" "$port" "$SHARED/leaf.key" "$SHARED/leaf.crt"
        KIND="$kind" DIR="$SHARED/$kind" DBPORT="$port" PROBE="$PROBE" SHARED="$SHARED" RUN="$FM_WORK/run-$n-$kind" \
            timeout --foreground 200 /usr/bin/python3 -B tools/e2e/data_mysql.py || fail "MySQL source, $kind, run $n"
        pkill -KILL -f "datadir=$SHARED/$kind" 2>/dev/null || true
    done
    pass "MySQL source run $n of $runs"
    n=$((n + 1))
done
