# Mounts, and if asked for a network, that only this script and what it starts can see. Sourced after lib.sh, from blood/.
#
#   own_mount PART... -- SCRIPT [ARGUMENT...]
#     bind FILE TARGET          FILE covers the file TARGET, such as the system's list of roots or /etc/hosts
#     tmpfs MEGABYTES FOLDER    FOLDER, below $FM_WORK, becomes a disk of that size, owned by the caller
#     net                       a network of its own with a loopback interface and nothing else: all of 127.0.0.0/8 and ::1, no way out
#     address A.B.C.D           after net: its loopback interface has this address as well
#     lowports                  after net: an ordinary user may open ports below 1024 in there. A part of its own, because the daemon
#                               may then do so too, and a missing "permission denied" would not show.
#
# This needs a privilege, and this file is the only place of tools/e2e that asks `sudo` for it. As root run these and nothing else:
#   always     unshare --mount, sh with the fixed text OWN_MOUNT_AS_ROOT, setpriv
#   bind       mount --bind FILE TARGET
#   tmpfs      mount -t tmpfs, with nosuid and nodev
#   net        unshare has --net as well, and `ip link set lo up` in there
#   address    ip address add A.B.C.D/32 dev lo
#   lowports   a 0 into net.ipv4.ip_unprivileged_port_start, which each network has for itself
#   The last three would change the host outside such a network. So they look first whether it is another one than that of the
#   process that started them, and `address` and `lowports` are refused without `net` before them.
# The rules:
# - Only with FM_E2E_SUDO_MOUNT=1, and only by `sudo -n`, which never asks for a password.
# - All of it lies in namespaces of its own. Nothing outside changes, and it ends with the last process in there.
# - `setpriv` gives up the user, the groups and every capability for good before anything of ours starts. If a part or that fails,
#   nothing starts. SCRIPT then runs from its beginning once more in there, as the caller.
# - Its environment is empty but for the names below and those in OWN_MOUNT_ENV. They are in the arguments of `sudo`, which every
#   user of the machine can read, so no secret may be among them.
# - A mistake in the script (an unknown part, a file that is not there) is a FAIL. Only what the machine refuses is a NEEDS.
#
# In the first run own_mount does not come back if it gets what it asks for: it waits for the second run and exits with its code. What
# that one left running in there is printed and ended, and a run that would have passed fails for it. Otherwise it returns, and
# OWN_MOUNT_WHY says why there is nothing. In the second run it returns with OWN_MOUNT=1. So a script calls it early, before it starts
# anything of its own, judges what it can without it and ends with `lacks`.
#
# A container whose only user is root needs no variable and no sudo. Then all of it runs as root, which is not how the product is used.
OWN_MOUNT=""
OWN_MOUNT_WHY=""
[ "$(id -u)" != 0 ] || [ -z "${SUDO_USER:-}" ] || fail "sudo is for the mount alone: start this as yourself with FM_E2E_SUDO_MOUNT=1"
OWN_MOUNT_AS_ROOT='
    user=$1 group=$2 own=""; shift 2
    while [ "${1:-}" != -- ]; do
        case ${1:-} in
            bind) mount --bind "$2" "$3" || exit 1
                  shift 3 ;;
            tmpfs) case $2 in ""|0*|*[!0-9]*) exit 1 ;; esac
                   mount -t tmpfs -o "size=${2}m,mode=0700,uid=$user,gid=$group,nosuid,nodev" tmpfs "$3" || exit 1
                   shift 3 ;;
            net) outside=$(readlink "/proc/$PPID/ns/net") && [ -n "$outside" ] && [ "$(readlink /proc/self/ns/net)" != "$outside" ] || exit 1
                 ip link set lo up || exit 1
                 own=1; shift ;;
            address) [ -n "$own" ] || exit 1
                     case $2 in ""|*[!0-9.]*) exit 1 ;; esac
                     ip address add "$2/32" dev lo || exit 1
                     shift 2 ;;
            lowports) [ -n "$own" ] || exit 1
                      [ "$user" = 0 ] || echo 0 >/proc/sys/net/ipv4/ip_unprivileged_port_start || exit 1
                      shift ;;
            *) exit 1 ;;
        esac
    done
    shift
    exec setpriv --reuid "$user" --regid "$group" --init-groups --inh-caps=-all --no-new-privs env -i "$@"'

# KIND [PID]: the number of a namespace, as the kernel gives it.
own_mount_space() { readlink "/proc/${2:-self}/ns/$1" 2>/dev/null | tr -dc 0-9; }

own_mount_parent() { sed -n 's/^PPid:[[:space:]]*//p' "/proc/$1/status" 2>/dev/null; }

# PID ANCESTOR: whether the one comes from the other, or is it.
own_mount_from() {
    up=$1
    while [ "${up:-0}" -gt 0 ]; do
        [ "$up" != "$2" ] || return 0
        up=$(own_mount_parent "$up")
    done
    return 1
}

# SPACE: every process of the caller in this mount namespace.
own_mount_in() { find /proc -maxdepth 3 -path '/proc/[0-9]*/ns/mnt' -lname "mnt:?$1?" 2>/dev/null | cut -d/ -f3; }

# PART... -- SCRIPT...: ends the script if it asks for something that is wrong on every machine.
own_mount_sound() {
    net=""
    while [ "${1:-}" != -- ]; do
        case ${1:-} in
            bind) [ -f "${2:-}" ] || fail "own_mount: there is no file ${2:-} to cover another one with"
                  [ -f "${3:-}" ] || fail "own_mount: there is no file ${3:-} to cover"
                  shift 3 ;;
            tmpfs) case ${2:-} in ""|0*|*[!0-9]*) fail "own_mount: a disk of ${2:-no} megabytes" ;; esac
                   [ -d "${3:-}" ] || fail "own_mount: there is no folder ${3:-}"
                   case $(readlink -f "$3") in "$(readlink -f "$FM_WORK")"/?*) ;; *) fail "own_mount: $3 is not below the work folder" ;; esac
                   shift 3 ;;
            net) net=1
                 shift ;;
            address) [ -n "$net" ] || fail "own_mount: address comes after net"
                     python3 -c 'import ipaddress, sys; ipaddress.IPv4Address(sys.argv[1])' "${2:-}" 2>/dev/null || fail "own_mount: ${2:-nothing} is no address"
                     shift 2 ;;
            lowports) [ -n "$net" ] || fail "own_mount: lowports comes after net"
                      shift ;;
            *) fail "own_mount: ${1:-nothing} is no part" ;;
        esac
    done
    [ -f "${2:-}" ] || fail "own_mount: there is no script ${2:-}"
}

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
            lowports) set -- "$@" lowports ;;
            address) set -- "$@" address "$1"
                     shift
                     left=$((left - 1)) ;;
            bind) set -- "$@" bind "$(readlink -f "$1")" "$(readlink -f "$2")"
                  shift 2
                  left=$((left - 2)) ;;
            tmpfs) set -- "$@" tmpfs "$1" "$(readlink -f "$2")"
                   shift 2
                   left=$((left - 2)) ;;
            --) parts=""
                set -- "$@" -- "OWN_MOUNT_FIRST=$$" "OWN_MOUNT_USER=$(id -u)"
                for name in PATH HOME USER LANG LC_ALL TMPDIR XDG_RUNTIME_DIR XDG_STATE_HOME FM_BIN FM_WORK PYTHONDONTWRITEBYTECODE ${OWN_MOUNT_ENV:-}; do
                    eval "[ -z \"\${$name:-}\" ] || set -- \"\$@\" \"$name=\$$name\""
                done
                set -- "$@" "$program" ;;
            *) fail "own_mount: $word is no part" ;;
        esac
    done
    # shellcheck disable=SC2086
    set -- unshare $spaces sh -c "$OWN_MOUNT_AS_ROOT" own_mount "$(id -u)" "$(id -g)" "$@"
    [ "$(id -u)" = 0 ] || set -- sudo -n "$@"
    "$@"
}

# For the second run, before it believes that it is one. It will end a whole mount namespace, and in the machine's own that is every
# process of the user. A variable proves nothing, because anybody can set it or leave it behind. So the kernel is asked:
# - the first run is alive, this process comes from it, and it has another mount namespace;
# - nobody is in this namespace but this process and what comes from it.
own_mount_second() {
    case $OWN_MOUNT_FIRST in *[!0-9]*) fail "own_mount: OWN_MOUNT_FIRST is no process" ;; esac
    here=$(own_mount_space mnt)
    outside=$(own_mount_space mnt "$OWN_MOUNT_FIRST")
    [ -n "$here" ] && [ -n "$outside" ] && [ "$here" != "$outside" ] || fail "this is not the second run of own_mount: no mount namespace of its own"
    own_mount_from "$$" "$OWN_MOUNT_FIRST" || fail "this is not the second run of own_mount: it does not come from process $OWN_MOUNT_FIRST"
    all=$(own_mount_in "$here")
    echo "$all" | grep -qx "$$" || fail "this is not the second run of own_mount: the search for processes does not even find this one"
    for pid in $all; do
        # The search itself has gone by now.
        own_mount_from "$pid" "$$" || [ ! -e "/proc/$pid" ] || fail "this is not the second run of own_mount: process $pid is in here too"
    done
    [ "$(id -u)" = "${OWN_MOUNT_USER:-}" ] || fail "the rights of the mount were not given up: this runs as $(id -u)"
}

# PART... --: whether each part is there. For the second run, before it forgets the first one.
own_mount_there() {
    while [ "${1:-}" != -- ]; do
        case $1 in
            net) outside=$(own_mount_space net "$OWN_MOUNT_FIRST")
                 [ -n "$outside" ] && [ "$(own_mount_space net)" != "$outside" ] || fail "the network is not our own"
                 shift ;;
            address) PATH="$PATH:/usr/sbin:/sbin" ip -o address show dev lo | grep -qF " $2/" || fail "the loopback interface has no address $2"
                     shift 2 ;;
            lowports) [ "$(id -u)" = 0 ] || [ "$(cat /proc/sys/net/ipv4/ip_unprivileged_port_start)" = 0 ] || fail "the ports below 1024 are closed"
                      shift ;;
            # The kernel writes a space in a path as \040.
            bind|tmpfs) awk '{ print $5 }' /proc/self/mountinfo | grep -qxF "$(readlink -f "$3" | sed 's/ /\\040/g')" || fail "there is no mount at $3"
                        shift 3 ;;
        esac
    done
}

# SPACE [PID]: ends every process of the caller in the mount namespace SPACE but PID. The kernel gives the number of a namespace that
# has gone to the next one at once, which may be another script's. So whoever calls this keeps SPACE alive until it is done.
own_mount_end() {
    # shellcheck disable=SC2034
    for round in 1 2 3 4 5; do
        pids=$(own_mount_in "$1" | grep -vx "${2:-0}" || true)
        [ -n "$pids" ] || return 0
        # shellcheck disable=SC2086
        kill -KILL $pids 2>/dev/null || true
        sleep 0.1
    done
}

# For the first run: opens the namespace that the second one named, and never its own. As long as this shell has descriptor 9, no other
# namespace gets that number. It is opened through a process that is in there, the waiting shell or the second run itself, and what was
# opened has to be the one that was named. If neither lives, nothing is looked for by a number that may be somebody else's by now:
# run_all.py finds what is left by its work folder.
HELD=""
own_mount_hold() {
    [ -z "$HELD" ] || return 0
    space=$(cat "$FM_WORK/own_mount.space" 2>/dev/null) || return 1
    case $space in ""|*[!0-9]*|"$(own_mount_space mnt)") return 1 ;; esac
    for pid in $(cat "$FM_WORK/own_mount.watch" "$FM_WORK/own_mount.second" 2>/dev/null); do
        # `command`, because a plain `exec` that cannot open a file ends the shell.
        command exec 9<"/proc/$pid/ns/mnt" || continue
        if [ "$(readlink /proc/self/fd/9)" = "mnt:[$space]" ]; then HELD=1; return 0; fi
        exec 9<&-
    done 2>/dev/null
    return 1
}
own_mount_sweep() { own_mount_hold || return 0; own_mount_end "$space"; }

# For the first run, which holds the namespace: what is still running in there, but for the waiting shell and its `tail`.
own_mount_left() {
    [ -n "$HELD" ] || return 0
    watch=$(cat "$FM_WORK/own_mount.watch" 2>/dev/null) || watch=0
    for pid in $(own_mount_in "$space"); do
        [ "$pid" != "$watch" ] && [ "$(own_mount_parent "$pid")" != "$watch" ] || continue
        words=$(tr '\0' ' ' 2>/dev/null <"/proc/$pid/cmdline" | cut -c1-160) || continue
        [ -z "$words" ] || echo "left running: $pid $words"
    done
}

own_mount() {
    own_mount_sound "$@"
    if [ -n "${OWN_MOUNT_FIRST:-}" ]; then
        own_mount_second
        own_mount_there "$@"
        first=$OWN_MOUNT_FIRST
        # A script that is started from here is no second run.
        unset OWN_MOUNT_FIRST OWN_MOUNT_USER
        # In this order, and the first run does it the other way round: so one of the two sees the other's file.
        echo "$$" >"$FM_WORK/own_mount.second"
        own_mount_space mnt >"$FM_WORK/own_mount.space"
        [ ! -e "$FM_WORK/own_mount.stop" ] || exit 143
        OWN_MOUNT=1
        # The first run may be killed without a word. Then everything in here ends, and this waiting shell last.
        (
            read -r me rest </proc/self/stat
            tail --pid="$first" -f /dev/null
            own_mount_end "$(own_mount_space mnt)" "$me"
        ) >/dev/null 2>&1 &
        echo "$!" >"$FM_WORK/own_mount.watch"
        return 0
    fi
    [ "$(id -u)" = 0 ] || [ "${FM_E2E_SUDO_MOUNT:-}" = 1 ] || { OWN_MOUNT_WHY="FM_E2E_SUDO_MOUNT=1 is not set"; return 0; }
    rm -f "$FM_WORK/own_mount.space" "$FM_WORK/own_mount.stop" "$FM_WORK/own_mount.watch" "$FM_WORK/own_mount.second"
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
    # The waiting shell lives as long as this one, so this fails only if somebody has killed it. Then nobody can look for what is still
    # running, and that is no pass. A script that ends before it comes to own_mount has named no namespace and may say 77.
    if ! own_mount_hold && { [ "$code" = 0 ] || [ -e "$FM_WORK/own_mount.space" ]; }; then
        echo "own_mount: the waiting shell is gone, so nobody could look for what is still running"
        case $code in 0|75|77) echo "FAIL the end of the script could not be judged"; code=1 ;; esac
    fi
    # As long as run_all.py gives a script's processes to end by themselves.
    tries=0
    left=$(own_mount_left)
    while [ -n "$left" ] && [ "$tries" -lt 10 ]; do
        tries=$((tries + 1))
        sleep 0.2
        left=$(own_mount_left)
    done
    if [ -n "$left" ]; then
        echo "$left"
        case $code in 0|75|77) echo "FAIL something was still running 2 s after the script had ended"; code=1 ;; esac
    fi
    exit "$code"
}

# Which user a daemon really has, for the log.
runs_as() { echo "$(cat "/proc/$1/comm") runs as $(ps -o user= -p "$1"), $(grep -E '^(Uid|CapEff|NoNewPrivs)' "/proc/$1/status" | tr -s '\t\n' '  ')"; }
