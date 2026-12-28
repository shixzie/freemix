# Sourced by the scripts that need more than blood, python3, curl and ffmpeg. No script in this directory installs anything:
# it uses what the machine has, and what is missing it names after "NEEDS" and ends with 77. tools/ci/test_ci.py keeps it so.
FM_PEERS="${FM_PEERS:-/var/tmp/fm-peers}"

has_package() { dpkg-query -W -f='${Status}\n' "$1" 2>/dev/null | grep -q ' ok installed'; }

# lacks_packages NAME...: a part of these is missing. tools/ci/image/needs.py reads the names.
lacks_packages() {
    absent=""
    for p in "$@"; do has_package "$p" || absent="$absent $p"; done
    [ -n "$absent" ] || absent=" $*"
    echo "NEEDS the Debian packages$absent"; exit 77
}
# want_packages NAME...: goes on only if every one is installed.
want_packages() { for one in "$@"; do has_package "$one" || lacks_packages "$@"; done; }

# trust_folder DIR: what lies there is run, often by root, and anybody can make a folder in /var/tmp. So it must belong to root
# or to the caller, and not everybody may write in it. One that is not there is no fault here.
trust_folder() {
    [ -e "$1" ] || return 0
    [ -n "$(find -H "$1" -prune \( -user 0 -o -user "$(id -u)" \) ! -perm -002 2>/dev/null)" ] || { echo "NEEDS $1 to belong to root or to this user, and to be closed to others: what lies there is run"; exit 77; }
}
# want_peer NAME FILE: a program of others that is no Debian package. Only a person fetches these, with tools/ci/peers.sh.
want_peer() { has_peer "$1" "$2" || lacks_peer "$1" "$FM_PEERS/$1"; }
has_peer() { trust_folder "$FM_PEERS"; trust_folder "$FM_PEERS/$1"; [ -e "$FM_PEERS/$1/$2" ]; }
lacks_peer() { echo "NEEDS $2, which \`sh tools/ci/peers.sh $1\` makes"; exit 77; }

# asks_network WHAT: for the few scripts whose subject lies in the network, such as a package manager that fetches what FreeMix depends on.
asks_network() { [ "${FM_NETWORK:-0}" = 1 ] || { echo "NEEDS the network, for $1; FM_NETWORK=1 allows it"; exit 77; }; }
