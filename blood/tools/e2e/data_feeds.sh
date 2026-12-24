#!/bin/sh
# The title data feeds against real peers: HTTPS, signed pushes, PostgreSQL, SQLite,
# workbooks from real programs, IRC and line streams. Three runs in a row by default.
# FM_DATA_MODE=daemon puts the real freemixd and freemix-cli behind the same peers instead of the probe,
# with titles on air recorded by FFmpeg (needs both built); data_daemon.sh does just that.
# It runs as root on a throwaway machine: it installs packages, names hosts in
# /etc/hosts and trusts a certificate authority that it makes itself.
. tools/e2e/data_lib.sh
[ "$(id -u)" = 0 ] || fail "this script changes /etc and must run as root on a throwaway machine"
{ [ -x /usr/sbin/ngircd ] && command -v sqlite3 soffice && [ -d /usr/lib/postgresql ] && /usr/bin/python3 -c 'import openpyxl'; } >/dev/null 2>&1 || {
    { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        postgresql sqlite3 python3-openpyxl libreoffice-calc ngircd openssl ca-certificates procps; } >"$FM_WORK/apt.log" 2>&1 || {
        tail -5 "$FM_WORK/apt.log"
        fail "the peers could not be installed"
    }
}
MODE="${FM_DATA_MODE:-probe}"
PROBE=/nonexistent
if [ "$MODE" = daemon ]; then
    need_binary freemixd
    need_binary freemix-cli
    need ffmpeg ffprobe
    # The daemon refuses HTTPS sources on private addresses, and nothing can switch that off. So this
    # machine gives itself a public address, on its loopback interface only.
    WEB_ADDR=11.22.33.44
    command -v ip >/dev/null 2>&1 || apt-get install -y --no-install-recommends iproute2 >/dev/null 2>&1 || fail "iproute2 could not be installed"
    ip address add "$WEB_ADDR/32" dev lo 2>/dev/null || ip address show dev lo | grep -q "$WEB_ADDR" || fail "the loopback interface takes no second address"
    FM_DAEMON=1
    sql_install
    export WEB_ADDR FM_DAEMON
else
    build_probe
fi
HOSTS_KEPT="$FM_WORK/hosts.kept"
ROOTS=/etc/ssl/certs/ca-certificates.crt
ROOTS_KEPT="$FM_WORK/roots.kept"
cp /etc/hosts "$HOSTS_KEPT"
cp "$ROOTS" "$ROOTS_KEPT"
SHARED="$(mktemp -d /tmp/data-feeds.XXXXXX)"
chmod 755 "$SHARED"
PGBIN="$(ls -d /usr/lib/postgresql/*/bin | sort -V | tail -1)"
restore() {
    code=$?
    trap - EXIT INT TERM
    pkill -KILL -f "$PROBE" 2>/dev/null || true
    pkill -KILL -f "ngircd.*$SHARED" 2>/dev/null || true
    [ ! -d "$SHARED/pg" ] || runuser -u postgres -- "$PGBIN/pg_ctl" -D "$SHARED/pg" -m immediate stop >/dev/null 2>&1 || true
    [ -z "${WEB_ADDR:-}" ] || ip address del "$WEB_ADDR/32" dev lo 2>/dev/null || true
    lan_down
    cat "$HOSTS_KEPT" >/etc/hosts
    cat "$ROOTS_KEPT" >"$ROOTS"
    pkill -KILL -f "datadir=$SHARED" 2>/dev/null || true
    rm -rf "$SHARED"
    exit "$code"
}
trap restore EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

lan_up
for host in away other; do echo "127.0.0.1 $host.example.test"; done >>/etc/hosts
for host in db irc; do echo "$LAN_ADDR $host.example.test"; done >>/etc/hosts
for host in feeds cdn; do echo "${WEB_ADDR:-127.0.0.1} $host.example.test"; done >>/etc/hosts
cd "$SHARED"
umask 022
for ca in ca wrong; do
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Data feeds $ca" -keyout $ca.key -out $ca.crt 2>/dev/null
    openssl req -newkey rsa:2048 -nodes -subj "/CN=feeds.example.test" -keyout $ca-leaf.key -out $ca.csr 2>/dev/null
    printf 'subjectAltName=DNS:*.example.test\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >ext
    openssl x509 -req -in $ca.csr -CA $ca.crt -CAkey $ca.key -CAcreateserial -days 2 -extfile ext -out $ca-leaf.crt 2>/dev/null
done
cat ca.crt >>"$ROOTS"
cd - >/dev/null

mkdir "$SHARED/pg"
cp "$SHARED/ca-leaf.key" "$SHARED/pg.key"
chown postgres "$SHARED/pg" "$SHARED/pg.key"
chmod 600 "$SHARED/pg.key"
PGADMIN="$(random_token)"
printf '%s' "$PGADMIN" >"$SHARED/pg.pw"
chown postgres "$SHARED/pg.pw"
chmod 600 "$SHARED/pg.pw"
(
    cd /tmp
    runuser -u postgres -- "$PGBIN/initdb" -D "$SHARED/pg" -U postgres -A scram-sha-256 --pwfile="$SHARED/pg.pw" --locale=C.UTF-8 >/dev/null
    # One login has to send its password as it is; the rest use SCRAM.
    { echo "host all bare 127.0.0.1/32 password"; echo "host all all 127.0.0.1/32 scram-sha-256"; echo "host all all $LAN_ADDR/32 scram-sha-256"; } >"$SHARED/pg/pg_hba.conf"
    runuser -u postgres -- "$PGBIN/pg_ctl" -D "$SHARED/pg" -w -l "$SHARED/pg/log" -o "-p 5544 -c listen_addresses=127.0.0.1,$LAN_ADDR -c unix_socket_directories= -c ssl=on -c ssl_cert_file=$SHARED/ca-leaf.crt -c ssl_key_file=$SHARED/pg.key" start >/dev/null
) || fail "PostgreSQL did not start"
if [ "$MODE" = daemon ]; then
    install -m 600 -o nobody "$SHARED/ca-leaf.key" "$SHARED/sql.key"
    chmod 644 "$SHARED/ca-leaf.crt"
    sql_run mysql84 "$SHARED/mysql84" 3410 "$SHARED/sql.key" "$SHARED/ca-leaf.crt"
    sql_run mariadb "$SHARED/mariadb" 3420 "$SHARED/sql.key" "$SHARED/ca-leaf.crt"
    sql_client mysql84 "$SHARED/mysql84" -N -e 'SELECT CONCAT("MySQL ", VERSION())'
    sql_client mariadb "$SHARED/mariadb" -N -e 'SELECT VERSION()'
fi
/usr/sbin/ngircd --version | head -1
"$PGBIN/postgres" --version
echo "sqlite3 $(sqlite3 --version | cut -d' ' -f1)"
soffice --version | head -1
/usr/bin/python3 -c 'import openpyxl; print("openpyxl", openpyxl.__version__)'

runs="${FM_DATA_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    if PROBE="$PROBE" SHARED="$SHARED" RUN="$FM_WORK/run-$n" PGPASSWORD="$PGADMIN" timeout 400 /usr/bin/python3 -B tools/e2e/data_feeds.py >"$FM_WORK/run-$n.out" 2>&1; then
        cat "$FM_WORK/run-$n.out"
    else
        cat "$FM_WORK/run-$n.out"
        fail "data feeds ($MODE) run $n"
    fi
    pass "data feeds ($MODE) run $n of $runs"
    n=$((n + 1))
done
