#!/bin/sh
# The title data feeds against real peers: HTTPS, signed pushes, PostgreSQL, SQLite,
# workbooks from real programs, IRC and line streams. Three runs in a row by default.
# FM_DATA_MODE=daemon puts the real freemixd and freemix-cli behind the same peers instead of the probe,
# with titles on air recorded by FFmpeg (needs both built); data_daemon.sh does just that.
# FM_DATA_PROBE names a freemix-data-probe that is built already; without it this script builds one.
#
# HTTPS, TLS and names need an /etc/hosts, a list of certificate authorities, two addresses and port 443 of their own. FM_E2E_SUDO_MOUNT=1 lets
# this script ask `sudo -n` for private mounts AND a private network, see own_mount.sh: nobody else sees them, and there is no way out of
# that network. Without it, or if sudo refuses, everything else is judged, and the script ends with 77.
# Every server runs as the user who starts this, with its files in the work folder. Only for root there is another one: PostgreSQL
# refuses root, so there it runs as the user of its Debian package.
. tools/e2e/data_lib.sh
. tools/e2e/own_mount.sh
PATH="$PATH:/usr/sbin"
PGBIN="$(ls -d /usr/lib/postgresql/*/bin 2>/dev/null | sort -V | tail -1)"
[ -n "$PGBIN" ] || ! command -v initdb >/dev/null || PGBIN="$(dirname "$(command -v initdb)")"
ROOTS=/etc/ssl/certs/ca-certificates.crt
there() { for tool in "$@"; do command -v "$tool" >/dev/null 2>&1 || return 1; done; }
{ [ -n "$PGBIN" ] && [ -f "$ROOTS" ] && there ngircd sqlite3 soffice openssl ps && /usr/bin/python3 -c 'import openpyxl' 2>/dev/null; } ||
    lacks_packages postgresql sqlite3 python3-openpyxl libreoffice-calc ngircd openssl ca-certificates procps
MODE="${FM_DATA_MODE:-probe}"
SHARED="$FM_WORK/shared"
PROBE=/nonexistent
SQL="" SHORT=""
FEEDS_ADDR=127.0.0.1
if [ "$MODE" = daemon ]; then
    need_binary freemixd
    need_binary freemix-cli
    need ffmpeg ffprobe
    # The daemon refuses HTTPS sources on private addresses, and nothing can switch that off. So the private network gets a public address.
    FEEDS_ADDR=11.22.33.44
    FM_DAEMON=1
    WEB_ADDR=$FEEDS_ADDR
    export WEB_ADDR FM_DAEMON
    for kind in mariadb mysql84; do
        why=$(sql_need "$kind") && code=0 || code=$?
        case $code in
            0) SQL="$SQL $kind" ;;
            77) SHORT="$SHORT; for $kind ${why#NEEDS }" ;;
            *) echo "$why"; exit 1 ;;
        esac
    done
elif [ -n "${FM_DATA_PROBE:-}" ]; then
    PROBE=$FM_DATA_PROBE
elif [ -z "${OWN_MOUNT_FIRST:-}" ]; then
    build_probe
else
    PROBE="$FM_WORK/freemix-data-probe"
fi

make_shared() ( # the certificates, and the two files that cover the system's
    [ "$(id -u)" != 0 ] || umask 022
    mkdir "$SHARED" && cd "$SHARED" || exit 1
    for ca in ca wrong; do
        openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Data feeds $ca" -keyout $ca.key -out $ca.crt
        openssl req -newkey rsa:2048 -nodes -subj "/CN=feeds.example.test" -keyout $ca-leaf.key -out $ca.csr
        printf 'subjectAltName=DNS:*.example.test\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >ext
        openssl x509 -req -in $ca.csr -CA $ca.crt -CAkey $ca.key -CAcreateserial -days 2 -extfile ext -out $ca-leaf.crt
    done 2>"$FM_WORK/openssl.log"
    cat "$ROOTS" ca.crt >roots
    cat /etc/hosts >hosts
    for host in away other; do echo "127.0.0.1 $host.example.test"; done >>hosts
    for host in db irc; do echo "$LAN_ADDR $host.example.test"; done >>hosts
    for host in feeds cdn; do echo "$FEEDS_ADDR $host.example.test"; done >>hosts
    openssl verify -CAfile roots ca-leaf.crt >/dev/null && ! openssl verify -CAfile roots wrong-leaf.crt >/dev/null 2>&1
)
[ -n "${OWN_MOUNT_FIRST:-}" ] || make_shared || { tail -5 "$FM_WORK/openssl.log"; fail "no certificates"; }

OWN_MOUNT_ENV="FM_DATA_MODE FM_DATA_RUNS FM_DATA_PROBE FM_PEERS PYTHONPATH"
own_mount net address "$LAN_ADDR" address 11.22.33.44 lowports bind "$SHARED/hosts" /etc/hosts bind "$SHARED/roots" "$ROOTS" -- tools/e2e/data_feeds.sh
NAMED=$OWN_MOUNT
if [ "$(id -u)" = 0 ]; then
    [ -n "$NAMED" ] || lacks "a private mount and network: $OWN_MOUNT_WHY"
    # The work folder is closed to others, and as root the servers run as others.
    chmod 711 "$FM_WORK"
    setpriv --reuid postgres --regid postgres --init-groups test -r "$SHARED/hosts" || lacks "a work folder that the user postgres can reach: PostgreSQL refuses root"
fi
[ -n "$NAMED" ] || echo "without HTTPS, TLS and names: $OWN_MOUNT_WHY"

as_postgres() { if [ "$(id -u)" = 0 ]; then setpriv --reuid postgres --regid postgres --init-groups "$@"; else "$@"; fi; }
SQL_PIDS="" RUNNING=""
restore() { # by process and never by a pattern: the work folder is also in the arguments of own_mount.sh's sudo
    code=$?
    trap - EXIT INT TERM
    [ -z "$RUNNING" ] || { kill -TERM "$RUNNING" 2>/dev/null; wait "$RUNNING"; } || true
    [ ! -s "$SHARED/pg/postmaster.pid" ] || as_postgres "$PGBIN/pg_ctl" -D "$SHARED/pg" -m immediate stop >/dev/null 2>&1 || true
    for pid in $SQL_PIDS; do kill -KILL "$pid" 2>/dev/null || true; done
    exit "$code"
}
trap restore EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

PGADMIN="$(random_token)"
mkdir "$SHARED/pg"
(umask 077; printf '%s' "$PGADMIN" >"$SHARED/pg.pw"; cp "$SHARED/ca-leaf.key" "$SHARED/pg.key")
[ "$(id -u)" != 0 ] || chown postgres "$SHARED/pg" "$SHARED/pg.key" "$SHARED/pg.pw"
PGLISTEN=127.0.0.1${NAMED:+,$LAN_ADDR}
(
    cd "$SHARED"
    as_postgres "$PGBIN/initdb" -D "$SHARED/pg" -U postgres -A scram-sha-256 --pwfile="$SHARED/pg.pw" --locale=C.UTF-8
    # One login has to send its password as it is; the rest use SCRAM.
    { echo "host all bare 127.0.0.1/32 password"; echo "host all all 127.0.0.1/32 scram-sha-256"; echo "host all all $LAN_ADDR/32 scram-sha-256"; } >"$SHARED/pg/pg_hba.conf"
    as_postgres "$PGBIN/pg_ctl" -D "$SHARED/pg" -w -l "$SHARED/pg/log" -o "-p 5544 -c listen_addresses=$PGLISTEN -c unix_socket_directories= -c ssl=on -c ssl_cert_file=$SHARED/ca-leaf.crt -c ssl_key_file=$SHARED/pg.key" start
) >"$FM_WORK/pg.out" 2>&1 </dev/null || { tail -5 "$FM_WORK/pg.out" "$SHARED/pg/log" 2>/dev/null; fail "PostgreSQL did not start"; }
[ -n "$NAMED" ] || SQL="" # both servers want TLS from their logins, under a name
if [ -n "$SQL" ]; then
    export SQL_HOME="$SHARED/sql"
    case "$SQL" in *mysql84*) sql_unpack "$SQL_HOME" ;; esac
    (umask 077; cp "$SHARED/ca-leaf.key" "$SHARED/sql.key")
    [ "$(id -u)" != 0 ] || chown nobody "$SHARED/sql.key"
    port=3410
    for kind in mysql84 mariadb; do
        case "$SQL" in *$kind*)
            sql_run "$kind" "$SHARED/$kind" "$port" "$SHARED/sql.key" "$SHARED/ca-leaf.crt"
            SQL_PIDS="$SQL_PIDS $SQL_PID"
            sql_client "$kind" "$SHARED/$kind" -N -e "SELECT CONCAT('$kind ', VERSION())" ;;
        esac
        port=$((port + 10))
    done
fi
ngircd --version | head -1
"$PGBIN/postgres" --version
echo "sqlite3 $(sqlite3 --version | cut -d' ' -f1)"
soffice --version | head -1
/usr/bin/python3 -c 'import openpyxl; print("openpyxl", openpyxl.__version__)'

runs="${FM_DATA_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    # In the background, so that a signal to this shell is heard before the run is over.
    NAMED="$NAMED" SQL="$SQL" PGBIN="$PGBIN" PROBE="$PROBE" SHARED="$SHARED" RUN="$FM_WORK/run-$n" PGPASSWORD="$PGADMIN" \
        timeout 400 /usr/bin/python3 -B tools/e2e/data_feeds.py >"$FM_WORK/run-$n.out" 2>&1 &
    RUNNING=$!
    if wait "$RUNNING"; then
        RUNNING=""
        cat "$FM_WORK/run-$n.out"
    else
        RUNNING=""
        cat "$FM_WORK/run-$n.out"
        fail "data feeds ($MODE) run $n"
    fi
    pass "data feeds ($MODE) run $n of $runs"
    n=$((n + 1))
done
[ -n "$NAMED" ] || SHORT="; for HTTPS, TLS and names a private mount and network ($OWN_MOUNT_WHY)$SHORT"
[ -z "$SHORT" ] || lacks "${SHORT#; }; all else passed"
