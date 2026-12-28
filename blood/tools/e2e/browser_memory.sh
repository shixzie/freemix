#!/bin/sh
# Web pages that take all the memory there is (IN-013), beside a show that is on air and records.
# freemixd starts through the package's start script in a control group of its own, as systemd gives a service one,
# and that group is a machine of FM_MACHINE_MIB. Needs cgroup v2 that root may change; exit 77 without it.
# See browser_lib.sh for the rest. It puts every process of this container into a group below the top one meanwhile.
# Outside its work folder it changes the control groups, a folder in /tmp and the user fmbrowser, and puts it back at its end.
TOP=/sys/fs/cgroup
[ -w "$TOP/cgroup.subtree_control" ] && grep -qw memory "$TOP/cgroup.controllers" || { echo "NEEDS cgroup v2 with the memory controller, and the right to change it"; exit 77; }
. tools/e2e/browser_lib.sh
REST=$TOP/fmrest-$$ HERE=$TOP/fmroom-$$ HAD=no
grep -qw memory "$TOP/cgroup.subtree_control" && HAD=yes
move() { # FROM TO: again until nobody is left, because processes start others meanwhile
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        # Its size is always 0: only reading it tells.
        [ -n "$(cat "$1/cgroup.procs")" ] || return 0
        for p in $(cat "$1/cgroup.procs"); do echo "$p" >"$2/cgroup.procs" 2>/dev/null || true; done
    done
}
leave() {
    code=$?
    trap - EXIT INT TERM
    echo $$ >"$TOP/cgroup.procs" 2>/dev/null || echo $$ >"$REST/cgroup.procs" 2>/dev/null || true
    [ ! -d "$HERE" ] || echo 1 >"$HERE/cgroup.kill" 2>/dev/null || true
    sleep 0.5
    [ ! -d "$HERE" ] || find "$HERE" -depth -type d -exec rmdir {} \; 2>/dev/null || true
    if [ "$HAD" = no ]; then
        echo -memory >"$TOP/cgroup.subtree_control" 2>/dev/null || true
        [ ! -d "$REST" ] || { move "$REST" "$TOP"; rmdir "$REST" 2>/dev/null || true; }
    fi
    set +e # or a code other than 0 ends the shell on the next line, before cleanup
    (exit "$code")
    cleanup
}
trap leave EXIT
if [ "$HAD" = no ]; then
    mkdir "$REST"
    for _ in 1 2 3 4 5 6 7 8; do
        move "$TOP" "$REST"
        { echo +memory >"$TOP/cgroup.subtree_control"; } 2>/dev/null && break
    done
fi
grep -qw memory "$TOP/cgroup.subtree_control" || { echo "NEEDS the memory controller for groups below the top one"; exit 77; }
# The script itself waits in `watch`; `unit` is the machine.
mkdir "$HERE"
echo +memory >"$HERE/cgroup.subtree_control"
mkdir "$HERE/watch" "$HERE/unit"
echo $((${FM_MACHINE_MIB:-4096} * 1048576)) >"$HERE/unit/memory.max"
[ ! -e "$HERE/unit/memory.swap.max" ] || echo 0 >"$HERE/unit/memory.swap.max"
# What systemd gives to the user of a service with Delegate=.
chown "$USER_NAME" "$HERE/cgroup.procs" "$HERE/unit" "$HERE/unit/cgroup.procs" "$HERE/unit/cgroup.subtree_control"
echo $$ >"$HERE/watch/cgroup.procs"
mkdir -p "$ROOM/lib/freemix"
cp "$SOURCE/tools/package/start" "$ROOM/lib/freemix/start"
chmod 755 "$ROOM/lib" "$ROOM/lib/freemix" "$ROOM/lib/freemix/start"
export BROWSER_UNIT="$HERE/unit"
in_room browser_memory.py
