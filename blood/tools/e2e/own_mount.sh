# Mounts, and if asked for a network, that only this script and what it starts can see. Sourced after lib.sh, from blood/.
#
#   own_mount PART... -- SCRIPT [ARGUMENT...]
#     bind FILE TARGET          FILE covers the file TARGET, such as the system's list of roots or /etc/hosts
#     tmpfs MEGABYTES FOLDER    FOLDER becomes a disk of that size, owned by the caller
#     net                       a network of its own with a loopback interface and nothing else: all of 127.0.0.0/8 and ::1, no
#                               way out. Ports below 1024 stay closed to an ordinary user in there too.
#
# This needs a privilege, and this file is the only place of tools/e2e that asks `sudo` for it. As root run these and nothing else:
#   always   unshare --mount, sh with the fixed text OWN_MOUNT_AS_ROOT, setpriv
#   bind     mount --bind FILE TARGET
#   tmpfs    mount -t tmpfs, with nosuid and nodev
#   net      unshare has --net as well, and `ip link set lo up` in there
# The rules:
# - Only with FM_E2E_SUDO_MOUNT=1, and only by `sudo -n`, which never asks for a password.
# - All of it lies in namespaces of its own. Nothing outside changes, and it ends with the last process in there.
# - `setpriv` gives up the user, the groups and every capability for good before anything of ours starts. If a part or that fails,
#   nothing starts. SCRIPT then runs from its beginning once more in there, as the caller.
# - Its environment is empty but for the names below and those in OWN_MOUNT_ENV. They are in the arguments of `sudo`, which every
#   user of the machine can read, so no secret may be among them.
#
# In the first run own_mount does not come back if it gets what it asks for: it waits for the second run, ends whatever that one
# left in there and exits with its code. Otherwise it returns, and OWN_MOUNT_WHY says why there is nothing. In the second run it
# returns with OWN_MOUNT=1. So a script calls it early, judges what it can without it and ends with `lacks`.
#
# Who starts the script as root needs no variable and no sudo. Then all of it runs as root, which is not how the product is used.
OWN_MOUNT=""
OWN_MOUNT_WHY=""
OWN_MOUNT_AS_ROOT='
    user=$1 group=$2; shift 2
    while [ "${1:-}" != -- ]; do
        case ${1:-} in
            bind) mount --bind "$2" "$3" || exit 1
                  shift 3 ;;
            tmpfs) case $2 in ""|*[!0-9]*) exit 1 ;; esac
                   mount -t tmpfs -o "size=${2}m,mode=0700,uid=$user,gid=$group,nosuid,nodev" tmpfs "$3" || exit 1
                   shift 3 ;;
            net) ip link set lo up || exit 1
                 shift ;;
            *) exit 1 ;;
        esac
    done
    shift
    exec setpriv --reuid "$user" --regid "$group" --init-groups --inh-caps=-all --no-new-privs env -i "$@"'

own_mount_space() { readlink "/proc/self/ns/$1" | tr -dc 0-9; }

# PROGRAM PART... -- ARGUMENT...: runs PROGRAM with the arguments beside the parts.
own_mount_beside() {
    program=$1 spaces=--mount left=$(($# - 1)) parts=1
    shift
    # Every word goes from the front to the end once, and the paths become whole ones on the way.
    while [ "$left" -gt 0 ]; do
        word=$1
        shift
        left=$((left - 1))
        if [ -z "$parts" ]; then
            set -- "$@" "$word"
            continue
        fi
        case $word in
            net) spaces="--mount --net"
                 set -- "$@" net ;;
            bind) set -- "$@" bind "$(readlink -f "$1")" "$(readlink -f "$2")"
                  shift 2
                  left=$((left - 2)) ;;
            tmpfs) set -- "$@" tmpfs "$1" "$(readlink -f "$2")"
                   shift 2
                   left=$((left - 2)) ;;
            --) parts=""
                set -- "$@" -- "OWN_MOUNT_FIRST=$$" "OWN_MOUNT_OUTSIDE=$(own_mount_space mnt)" "OWN_MOUNT_OUTSIDE_NET=$(own_mount_space net)" "OWN_MOUNT_USER=$(id -u)"
                for name in PATH HOME USER LANG LC_ALL TMPDIR XDG_RUNTIME_DIR XDG_STATE_HOME FM_BIN FM_WORK PYTHONDONTWRITEBYTECODE ${OWN_MOUNT_ENV:-}; do
                    eval "[ -z \"\${$name:-}\" ] || set -- \"\$@\" \"$name=\$$name\""
                done
                set -- "$@" "$program" ;;
            *) echo "own_mount: $word is no part" >&2
               return 2 ;;
        esac
    done
    # shellcheck disable=SC2086
    set -- unshare $spaces sh -c "$OWN_MOUNT_AS_ROOT" own_mount "$(id -u)" "$(id -g)" "$@"
    [ "$(id -u)" = 0 ] || set -- sudo -n "$@"
    "$@"
}

# SPACE [PID]: ends every process of the caller in the mount namespace SPACE but PID.
own_mount_end() {
    for round in 1 2 3 4 5; do
        pids=$(find /proc -maxdepth 3 -path '/proc/[0-9]*/ns/mnt' -lname "mnt:?$1?" 2>/dev/null | cut -d/ -f3 | grep -vx "${2:-0}" || true)
        [ -n "$pids" ] || return 0
        # shellcheck disable=SC2086
        kill -KILL $pids 2>/dev/null || true
        sleep 0.1
    done
}

# For the first run: ends what is left in the namespace that the second one named, and never anything in its own.
own_mount_sweep() {
    space=$(cat "$FM_WORK/own_mount.space" 2>/dev/null) || return 0
    case $space in ""|*[!0-9]*|"$(own_mount_space mnt)") return 0 ;; esac
    own_mount_end "$space"
}

# PART... --: whether each part is there. For the second run.
own_mount_there() {
    while [ "${1:-}" != -- ]; do
        case ${1:-} in
            net) [ "$(own_mount_space net)" != "${OWN_MOUNT_OUTSIDE_NET:-}" ] || fail "the network is not our own"
                 shift ;;
            bind|tmpfs) awk -v to="$(readlink -f "$3")" '$5 == to { found = 1 } END { exit !found }' /proc/self/mountinfo || fail "there is no mount at $3"
                        shift 3 ;;
            *) fail "own_mount: ${1:-nothing} is no part" ;;
        esac
    done
}

own_mount() {
    if [ -n "${OWN_MOUNT_FIRST:-}" ]; then
        # Somebody may have set the variable by hand. What follows ends a whole namespace, so it has to be another one.
        case "${OWN_MOUNT_OUTSIDE:-}" in ""|*[!0-9]*|"$(own_mount_space mnt)") fail "this is not the second run of own_mount" ;; esac
        [ "$(id -u)" = "${OWN_MOUNT_USER:-}" ] || fail "the rights of the mount were not given up: this runs as $(id -u)"
        own_mount_there "$@"
        own_mount_space mnt >"$FM_WORK/own_mount.space"
        [ ! -e "$FM_WORK/own_mount.stop" ] || exit 143
        OWN_MOUNT=1
        # The first run may be killed without a word. Then everything in here ends, and this waiting shell last.
        (
            read -r me rest </proc/self/stat
            tail --pid="$OWN_MOUNT_FIRST" -f /dev/null
            own_mount_end "$(own_mount_space mnt)" "$me"
        ) >/dev/null 2>&1 &
        return 0
    fi
    [ "$(id -u)" = 0 ] || [ "${FM_E2E_SUDO_MOUNT:-}" = 1 ] || { OWN_MOUNT_WHY="FM_E2E_SUDO_MOUNT=1 is not set"; return 0; }
    rm -f "$FM_WORK/own_mount.space" "$FM_WORK/own_mount.stop"
    # Once with a program that does nothing, to learn whether it can be had.
    own_mount_beside true "$@" 2>"$FM_WORK/own_mount.err" || { OWN_MOUNT_WHY="not to be had: $(head -c 300 "$FM_WORK/own_mount.err")"; return 0; }
    SECOND=""
    # The signals that end this run lead here too, by the traps of lib.sh.
    trap 'code=$?; trap - EXIT; : >"$FM_WORK/own_mount.stop"; own_mount_sweep; [ -z "$SECOND" ] || wait "$SECOND" || true; own_mount_sweep; exit "$code"' EXIT
    own_mount_beside sh "$@" &
    SECOND=$!
    code=0
    wait "$SECOND" || code=$?
    SECOND=""
    exit "$code"
}

# Which user a daemon really has, for the log.
runs_as() { echo "$(cat "/proc/$1/comm") runs as $(ps -o user= -p "$1"), $(grep -E '^(Uid|CapEff|NoNewPrivs)' "/proc/$1/status" | tr -s '\t\n' '  ')"; }
