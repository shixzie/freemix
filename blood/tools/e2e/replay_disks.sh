#!/bin/sh
# OR-012. A replay camera whose own disk hangs, goes away or is full stops only its own recording, says why, and has it back with
# the disk. Eight local inputs, each with a directory of its own; that of input 102 is on an ext4 image which is frozen
# with fsfreeze, so that a write hangs in the kernel and no signal ends it, and that of 104 on another, which is filled.
# About one minute, as root:
#   sudo -n unshare -m --propagation private env FM_BIN=... FM_WORK=... sh tools/e2e/replay_disks.sh
# In a mount namespace of its own the machine's table never has these mounts. Script, keeper and daemon share it.
#   1. frozen for ten seconds: the status says `disk_hangs` for 102 and nothing for the others, an event of the others is
#      saved meanwhile, and after the thaw 102 is recorded again;
#   2. the directory of 103 is replaced by a file and comes back: `disk_gone`, and it is recorded again;
#   3. the disk of 104 is filled below the reserve and emptied: `disk_full`, and it is recorded again;
#   4. SIGTERM while 102 is frozen: the project is closed in order, and the log names the input that nobody waits for;
#   5. the next start has the event, and the untouched cameras lack no picture of the whole time.
# With REPLAY_DISKS_KILL=1 it only shows that nothing is left behind when the script itself is killed.
# If the daemon says that the show itself left out ticks, and only those are missing, it ends with "NO VERDICT" and 75.
. tools/e2e/lib.sh
need python3 setsid
[ "$(id -u)" = 0 ] || lacks "root, for an image that is mounted and frozen"
for tool in mkfs.ext4 losetup mount umount fsfreeze; do command -v "$tool" >/dev/null 2>&1 || lacks "$tool"; done
need_binary freemixd
need_binary freemix-cli

# The keeper is the only one that cleans up, also when this script is killed: it lives on its own and watches the PID.
# Thaw first, or the daemon's thread cannot end and the image cannot be unmounted.
# The mount table has the real path: with a link in it, neither the keeper nor left_behind() would find the mounts.
FM_WORK=$(cd "$FM_WORK" && pwd -P)
export FM_WORK
MNT="$FM_WORK/disk"
MNT_FULL="$FM_WORK/full"
export MNT MNT_FULL
keeper() {
    setsid sh -c '
        over=""
        trap "over=1" TERM INT HUP
        while [ -z "$over" ] && kill -0 "$1" 2>/dev/null; do sleep 0.2; done
        trap "" TERM INT HUP
        fsfreeze -u "$MNT" 2>/dev/null
        if [ -s "$FM_WORK/daemon.pid" ]; then kill -KILL "$(cat "$FM_WORK/daemon.pid")" 2>/dev/null; fi
        for place in "$MNT" "$MNT_FULL"; do
            n=0
            while grep -q " $place " /proc/mounts && [ "$n" -lt 12 ]; do umount "$place" 2>/dev/null || sleep 0.1; n=$((n + 1)); done
            umount -l "$place" 2>/dev/null
            for loop in $(losetup -j "$place.img" -O NAME -n 2>/dev/null); do losetup -d "$loop"; done
            rm -f "$place.img"
        done
        : > "$FM_WORK/cleaned"' keeper "$1" >/dev/null 2>&1 &
    KEEPER=$!
}
left_behind() {
    for place in "$MNT" "$MNT_FULL"; do
        if grep -q " $place " /proc/mounts || [ -e "$place.img" ] || [ -n "$(losetup -j "$place.img" 2>/dev/null)" ]; then return 0; fi
    done
    return 1
}
clean() {
    code=$?
    trap - EXIT INT TERM
    kill -TERM "$KEEPER" 2>/dev/null || true
    wait "$KEEPER" 2>/dev/null || true
    if left_behind; then
        echo "FAIL an image or its mount was left behind" >&2
        [ "$code" != 0 ] || code=1
    fi
    exit "$code"
}
# disk DIR CAMERA: an image of 1.5 GiB, three times the reserve, which takes only what is written to it.
disk() {
    mkdir "$1"
    truncate -s 1536M "$1.img"
    mkfs.ext4 -q -m 0 "$1.img"
    mount -o loop "$1.img" "$1"
    grep -q " $1 " /proc/mounts || fail "the mount table does not name $1, so nobody could see that it was left behind"
    mkdir "$1/camera $2"
}

if [ "${REPLAY_DISKS_KILL:-}" = 1 ]; then
    if [ -n "${REPLAY_DISKS_VICTIM:-}" ]; then
        keeper $$
        disk "$MNT" 102
        disk "$MNT_FULL" 104
        fsfreeze -f "$MNT"
        : > "$FM_WORK/frozen"
        exec sleep 600
    fi
    REPLAY_DISKS_VICTIM=1 sh "$0" &
    VICTIM=$!
    n=0
    while [ ! -e "$FM_WORK/frozen" ]; do n=$((n + 1)); [ "$n" -lt 300 ] || fail "the image was not frozen"; sleep 0.1; done
    kill -KILL "$VICTIM"
    n=0
    while [ ! -e "$FM_WORK/cleaned" ]; do n=$((n + 1)); [ "$n" -lt 100 ] || fail "nobody cleaned up after a killed script"; sleep 0.1; done
    if left_behind; then fail "a killed script left its image behind"; fi
    pass "a killed script leaves no mount, no loop device and no image"
    exit 0
fi

keeper $$
trap clean EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
disk "$MNT" 102
disk "$MNT_FULL" 104
code=0
python3 -B -u tools/e2e/replay_disks.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "replay_disks: see above"
pass "replay_disks"
