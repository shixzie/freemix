# Sourced by the scripts that need more than blood, python3, curl, ffmpeg and procps. No script in this directory installs anything:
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
# Without pgrep a check that nothing is left would pass, and a clean-up would leave everything.
command -v pgrep >/dev/null 2>&1 && command -v pkill >/dev/null 2>&1 || lacks_packages procps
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
same_sum() { # SHA-256-OR-512 FILE
    [ -f "$2" ] || return 1
    case ${#1} in 64) bits=256 ;; 128) bits=512 ;; *) return 1 ;; esac
    if command -v "sha${bits}sum" >/dev/null 2>&1; then echo "$1  $2" | "sha${bits}sum" -c -; else echo "$1  $2" | shasum -a "$bits" -c -; fi >/dev/null 2>&1
}
# peer_file NAME FILE: leaves in $PEER_FILE the path of a file of tools/ci/peers.tsv, whose sum is compared again at each use.
PEER_TABLE="$PWD/tools/ci/peers.tsv"
peer_file() {
    peer_sum=$(awk -F '\t' -v name="$1" -v file="$2" -v here="$(uname -s)-$(uname -m)" '$1 == name && $3 == file && ($2 == "any" || $2 == here) { print $4 }' "$PEER_TABLE")
    [ -n "$peer_sum" ] || { echo "NEEDS another machine: there is no $1 for $(uname -sm)"; exit 77; }
    want_peer "$1" "$2"
    PEER_FILE="$FM_PEERS/$1/$2"
    same_sum "$peer_sum" "$PEER_FILE" || { echo "FAIL $PEER_FILE is not the file we know; tools/ci/peers.sh $1 fetches it again"; exit 1; }
}
want_root() { [ "$(id -u)" = 0 ] || { echo "NEEDS root, $1"; exit 77; }; } # WHY
# What a script changes on the machine outside $FM_WORK it borrows with these, and its trap for EXIT calls give_back, which returns only what
# was not there before. MANIFEST.tsv names such scripts (`changes:`), and tools/ci/test_ci.py finds the others.
BORROWED_USERS="" BORROWED_ADDRESSES="" BORROWED_MODULES="" BORROWED_DISKS=""
borrow_user() { # NAME OPTION-OF-USERADD...
    who=$1; shift
    id "$who" >/dev/null 2>&1 || { useradd "$@" "$who" && BORROWED_USERS="$BORROWED_USERS $who"; }
}
borrow_address() { # ADDRESS: on the loopback interface
    command -v ip >/dev/null 2>&1 || lacks_packages iproute2
    ! ip address show dev lo | grep -qF " $1/" || return 0
    ip address add "$1/32" dev lo && BORROWED_ADDRESSES="$BORROWED_ADDRESSES $1"
}
borrow_module() { # NAME: false if this kernel has none; $MODULE_SAID has the reason
    [ ! -d "/sys/module/$(echo "$1" | tr - _)" ] || return 0
    MODULE_SAID=$(modprobe "$1" 2>&1) && BORROWED_MODULES="$1 $BORROWED_MODULES"
}
# borrow_disks: what is mounted below $FM_WORK, and the loop devices whose files lie there, go when the script ends.
borrow_disks() { command -v losetup >/dev/null 2>&1 || lacks_packages mount; BORROWED_DISKS=$FM_WORK; }
give_back() {
    if [ -n "$BORROWED_DISKS" ]; then
        awk -v below="$BORROWED_DISKS/" 'index($2, below) == 1 { print $2 }' /proc/self/mounts | sort -r | while read -r at; do umount -l "$at" 2>/dev/null || true; done
        losetup -l -n -O NAME,BACK-FILE | while read -r loop file; do case "$file" in "$BORROWED_DISKS"/*) losetup -d "$loop" 2>/dev/null || true ;; esac; done
    fi
    for one in $BORROWED_USERS; do
        for _ in 1 2 3 4 5 6 7 8 9 10; do pkill -KILL -u "$one" 2>/dev/null || true; ! userdel -r "$one" >/dev/null 2>&1 || break; sleep 0.2; done
        ! id "$one" >/dev/null 2>&1 || echo "WARNING the user $one is still there" >&2
    done
    for one in $BORROWED_ADDRESSES; do ip address del "$one/32" dev lo 2>/dev/null || true; done
    for one in $BORROWED_MODULES; do modprobe -r "$one" 2>/dev/null || true; done
    BORROWED_USERS="" BORROWED_ADDRESSES="" BORROWED_MODULES="" BORROWED_DISKS=""
}
# A script with a trap for its clean-up writes `timeout --foreground`. Without it timeout makes a process group of its own: the signal that stops
# the script does not reach the program, the shell waits for that before it runs the trap, and run_all.py kills it 15 seconds later. With it
# timeout ends, at its limit, only the program itself, and what that has started is ended by end_own in the trap.
# end_own FOLDER PROGRAM...: ends the programs of these names that this run started, and never those of another run beside it: FOLDER, the work
# folder, is in their arguments or in their environment. The name of a program alone, even with $FM_BIN before it, is shared by all runs.
end_own() {
    own=$1; shift
    case "$own" in /*/*) ;; *) return 0 ;; esac
    for one in "$@"; do
        for p in $(pgrep -f -- "$one"); do
            ran=$(readlink "/proc/$p/exe" 2>/dev/null) || continue
            ran=${ran% (deleted)}
            [ "${ran##*/}" = "$one" ] || continue
            cat "/proc/$p/cmdline" "/proc/$p/environ" 2>/dev/null | tr '\0' '\n' |
                OWN="$own" awk '{ i = index($0, ENVIRON["OWN"]); c = substr($0, i + length(ENVIRON["OWN"]), 1); if (i && (c == "" || c == "/")) found = 1 } END { exit !found }' || continue
            kill -KILL "$p" 2>/dev/null || true
        done
    done
}
# asks_network WHAT: for the few scripts whose subject lies in the network, such as a package manager that fetches what FreeMix depends on.
asks_network() { [ "${FM_NETWORK:-0}" = 1 ] || { echo "NEEDS the network, for $1; FM_NETWORK=1 allows it"; exit 77; }; }
