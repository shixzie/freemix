# Sourced by data_NAME.sh from blood/: builds freemix-data-probe from the daemon's own sources.
. tools/e2e/lib.sh
# The studio's network, for servers that are reached by name: a name that leads to this machine itself is refused.
LAN_ADDR=10.77.0.1
export LAN_ADDR
lan_up() {
    command -v ip >/dev/null 2>&1 || apt-get install -y --no-install-recommends iproute2 >/dev/null 2>&1 || fail "iproute2 could not be installed"
    ip address add "$LAN_ADDR/32" dev lo 2>/dev/null || ip address show dev lo | grep -q "$LAN_ADDR" || fail "the loopback interface takes no second address"
}
lan_down() { ip address del "$LAN_ADDR/32" dev lo 2>/dev/null || true; }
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
# MySQL and MariaDB. Debian has MariaDB; Oracle's own packages of MySQL are fetched once, checked against
# the sums below, and only unpacked: nothing of them is installed.
SQL_HOME=/opt/fm-sql # the servers run as nobody, who may not look into /root
sql_fetch() { # NAME SHA256 PATH
    [ -d "$SQL_HOME/$1/ok" ] && return 0
    curl -fsS -m 300 -o "$FM_WORK/one.deb" "https://repo.mysql.com/apt/debian/pool/$3" || return 1
    echo "$2  $FM_WORK/one.deb" | sha256sum -c --status || fail "$3 is not the package it was"
    (umask 022; mkdir -p "$SQL_HOME/$1" && dpkg-deb -x "$FM_WORK/one.deb" "$SQL_HOME/$1")
}
sql_install() {
    need_x86 "Oracle has MySQL for Debian on amd64 only"
    [ -x /usr/sbin/mariadbd ] || DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends mariadb-server-core mariadb-client-core >"$FM_WORK/apt-sql.log" 2>&1 || fail "MariaDB could not be installed"
    apt-get install -y --no-install-recommends libaio1t64 libmecab2 libnuma1 libtirpc3t64 >>"$FM_WORK/apt-sql.log" 2>&1 || fail "the libraries of MySQL could not be installed"
    v=mysql-8.4-lts/m/mysql-community/mysql-community
    sql_fetch mysql84 f38975e7215abcb49af49492edbb0d93c054884510f88de9e52ce590cda21e92 "${v}-server-core_8.4.13.1-1debian13_amd64.deb" &&
        sql_fetch mysql84 15c27f8b10927b35c183230bfd2627e263f7217904f5349ac32603f5e9a0a85b "${v}-client-core_8.4.13.1-1debian13_amd64.deb" &&
        sql_fetch mysql84 4e6427e1c7d1bdcaa06cdd848b7e13389120ccbf773e06760079b70d80a66bd1 "${v}-client-plugins_8.4.13.1-1debian13_amd64.deb" || fail "MySQL 8.4 could not be fetched"
    v=mysql-8.0/m/mysql-community/mysql-community
    sql_fetch mysql80 044382821e4e9d00e20f946d252cfadae593f69f0e10e1ad25a453963fb728a9 "${v}-server-core_8.0.46-1debian12_amd64.deb" || fail "MySQL 8.0 could not be fetched"
    (umask 022; mkdir -p "$SQL_HOME/mysql84/ok" "$SQL_HOME/mysql80/ok" "$SQL_HOME/lib")
    # Debian 13 calls the same library by another name.
    ln -sf /usr/lib/x86_64-linux-gnu/libaio.so.1t64 "$SQL_HOME/lib/libaio.so.1"
}
sql_run() { # KIND DIR PORT KEY CERT: creates DIR on first use, then starts the server and waits for it
    kind=$1 dir=$2 port=$3
    common="--no-defaults --user=nobody --datadir=$dir/data --port=$port --bind-address=127.0.0.1,$LAN_ADDR --socket=$dir/sock --pid-file=$dir/pid --ssl-cert=$5 --ssl-key=$4"
    case "$kind" in
        mariadb) exe=/usr/sbin/mariadbd ;;
        *) exe="$SQL_HOME/$kind/usr/sbin/mysqld"; common="$common --mysqlx=OFF --secure-file-priv=NULL --lc-messages-dir=$SQL_HOME/$kind/usr/share/mysql-8.${kind#mysql8} --plugin-dir=$SQL_HOME/$kind/usr/lib/mysql/plugin" ;;
    esac
    [ "$kind" != mysql84 ] || common="$common --mysql-native-password=ON"
    if [ ! -d "$dir" ]; then
        mkdir "$dir"; chown nobody "$dir"
        if [ "$kind" = mariadb ]; then
            mariadb-install-db --no-defaults --user=nobody --datadir="$dir/data" --auth-root-authentication-method=normal --skip-test-db >"$dir/init.log" 2>&1
        else LD_LIBRARY_PATH="$SQL_HOME/lib" "$exe" --no-defaults --initialize-insecure --secure-file-priv=NULL --user=nobody --datadir="$dir/data" >"$dir/init.log" 2>&1; fi ||
            { tail -5 "$dir/init.log"; fail "$kind could not make its data folder"; }
    fi
    # shellcheck disable=SC2086
    LD_LIBRARY_PATH="$SQL_HOME/lib" setsid "$exe" $common >>"$dir/log" 2>&1 &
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
