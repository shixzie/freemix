# Sourced by data_NAME.sh from blood/: builds freemix-data-probe from the daemon's own sources.
. tools/e2e/lib.sh
# The studio's network, for servers that are reached by name: a name that leads to this machine itself is refused.
LAN_ADDR=10.77.0.1
export LAN_ADDR
build_probe() {
    tree="$FM_WORK/tree"
    mkdir -p "$tree/apps"
    cp -a pkgs package.lock workspace.blood "$tree/"
    cp -a .blood "$tree/.blood"
    cp -a apps/freemixd "$tree/apps/freemixd"
    cp -a tools/e2e/data_probe "$tree/apps/freemix-data-probe"
    PROBE="$FM_WORK/freemix-data-probe"
    (cd "$tree" && blood build --dev --db "$FM_BIN/../data-probe-db" freemix_data_probe.main -o "$PROBE") >"$FM_WORK/build.log" 2>&1 || {
        tail -40 "$FM_WORK/build.log"
        fail "freemix-data-probe did not build"
    }
}
# MySQL and MariaDB. Debian has MariaDB; Oracle's own packages of MySQL come from tools/ci/peers.sh and are only unpacked, for this run:
# nothing of them is installed.
sql_need() { # [KIND]: what sql_unpack and sql_run will need for it, or for all, asked before anything is changed
    [ "${1:-}" = mariadb ] || need_x86 "Oracle has MySQL for Debian on amd64 only"
    case "${1:-}" in mysql*) ;; *) want_packages mariadb-server-core mariadb-client-core ;; esac
    [ "${1:-}" != mariadb ] || return 0
    want_packages libaio1t64 libmecab2 libnuma1 libtirpc3t64
    for one in server84 client84 plugins84 server80; do peer_file mysql $one.deb; done
}
sql_unpack() { # FOLDER: one that nobody may look into, for the servers run as that user
    export SQL_HOME="$1"
    (umask 022; mkdir -p "$SQL_HOME/mysql84" "$SQL_HOME/mysql80" "$SQL_HOME/lib")
    for one in server84 client84 plugins84 server80; do
        peer_file mysql $one.deb
        (umask 022; dpkg-deb -x "$PEER_FILE" "$SQL_HOME/mysql8${one##*8}") || fail "unpacking MySQL"
    done
    # Debian 13 calls the same library by another name.
    ln -sf /usr/lib/x86_64-linux-gnu/libaio.so.1t64 "$SQL_HOME/lib/libaio.so.1"
}
sql_run() { # KIND DIR PORT KEY CERT: creates DIR on first use, then starts the server, $SQL_PID, and waits for it
    kind=$1 dir=$2 port=$3 as=""
    [ "$(id -u)" != 0 ] || as="--user=nobody" # for anybody else it runs as that user
    common="--no-defaults $as --datadir=$dir/data --port=$port --bind-address=127.0.0.1,$LAN_ADDR --socket=$dir/sock --pid-file=$dir/pid --ssl-cert=$5 --ssl-key=$4"
    case "$kind" in
        mariadb) exe=$(PATH="$PATH:/usr/sbin" command -v mariadbd) ;;
        *) exe="$SQL_HOME/$kind/usr/sbin/mysqld"; common="$common --mysqlx=OFF --secure-file-priv=NULL --lc-messages-dir=$SQL_HOME/$kind/usr/share/mysql-8.${kind#mysql8} --plugin-dir=$SQL_HOME/$kind/usr/lib/mysql/plugin" ;;
    esac
    [ "$kind" != mysql84 ] || common="$common --mysql-native-password=ON"
    if [ ! -d "$dir" ]; then
        mkdir "$dir"; [ -z "$as" ] || chown nobody "$dir"
        # shellcheck disable=SC2086
        if [ "$kind" = mariadb ]; then
            mariadb-install-db --no-defaults $as --datadir="$dir/data" --auth-root-authentication-method=normal --skip-test-db >"$dir/init.log" 2>&1
        else LD_LIBRARY_PATH="$SQL_HOME/lib" "$exe" --no-defaults --initialize-insecure --secure-file-priv=NULL $as --datadir="$dir/data" >"$dir/init.log" 2>&1; fi ||
            { tail -5 "$dir/init.log"; fail "$kind could not make its data folder"; }
    fi
    # shellcheck disable=SC2086
    LD_LIBRARY_PATH="$SQL_HOME/lib" setsid "$exe" $common >>"$dir/log" 2>&1 &
    SQL_PID=$!
    tries=0
    until sql_client "$kind" "$dir" -e 'SELECT 1' >/dev/null 2>&1; do
        tries=$((tries + 1)); [ "$tries" -lt 150 ] || { tail -8 "$dir/log"; fail "$kind did not start"; }
        sleep 0.2
    done
}
sql_client() { # KIND DIR ARGS...
    kind=$1 dir=$2; shift 2
    if [ "$kind" = mariadb ]; then mariadb --no-defaults -u root -S "$dir/sock" "$@"
    else "$SQL_HOME/mysql84/usr/bin/mysql" --no-defaults --plugin-dir="$SQL_HOME/mysql84/usr/lib/mysql/plugin" -u root -S "$dir/sock" "$@"; fi
}
