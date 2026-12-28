#!/bin/sh
# OR-012. A replay camera whose own disk hangs or goes away stops only its own recording, says why, and has it back with
# the disk. Eight local inputs, each with a directory of its own; that of input 102 is on an ext4 image which is frozen
# with fsfreeze, so that a write hangs in the kernel and no signal ends it. About one minute, as root:
#   fm-e2e sudo -n env FM_BIN=... FM_WORK=... sh tools/e2e/replay_disks.sh
#   1. frozen for ten seconds: the status says `disk_hangs` for 102 and nothing for the others, an event of the others is
#      saved meanwhile, and after the thaw 102 is recorded again;
#   2. the directory of 103 is replaced by a file and comes back: `disk_gone`, and it is recorded again;
#   3. SIGTERM while 102 is frozen: the project is closed in order, and the log names the input that nobody waits for;
#   4. the next start has the event, and the untouched cameras lack no picture of the whole time.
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
MNT="$FM_WORK/disk"
IMAGE="$FM_WORK/disk.img"
export MNT IMAGE
keeper() {
    setsid sh -c '
        over=""
        trap "over=1" TERM INT HUP
        while [ -z "$over" ] && kill -0 "$1" 2>/dev/null; do sleep 0.2; done
        trap "" TERM INT HUP
        fsfreeze -u "$MNT" 2>/dev/null
        if [ -s "$FM_WORK/daemon.pid" ]; then kill -KILL "$(cat "$FM_WORK/daemon.pid")" 2>/dev/null; fi
        n=0
        while grep -q " $MNT " /proc/mounts && [ "$n" -lt 25 ]; do umount "$MNT" 2>/dev/null || sleep 0.1; n=$((n + 1)); done
        umount -l "$MNT" 2>/dev/null
        for loop in $(losetup -j "$IMAGE" -O NAME -n 2>/dev/null); do losetup -d "$loop"; done
        rm -f "$IMAGE"
        : > "$FM_WORK/cleaned"' keeper "$1" >/dev/null 2>&1 &
    KEEPER=$!
}
clean() {
    code=$?
    trap - EXIT INT TERM
    kill -TERM "$KEEPER" 2>/dev/null || true
    wait "$KEEPER" 2>/dev/null || true
    if grep -q " $MNT " /proc/mounts || [ -e "$IMAGE" ] || [ -n "$(losetup -j "$IMAGE" 2>/dev/null)" ]; then
        echo "FAIL the image or its mount was left behind" >&2
        [ "$code" != 0 ] || code=1
    fi
    exit "$code"
}
frozen_disk() {
    mkdir "$MNT"
    truncate -s 1536M "$IMAGE"
    mkfs.ext4 -q -m 0 "$IMAGE"
    mount -o loop "$IMAGE" "$MNT"
    mkdir "$MNT/camera 102"
}

if [ "${REPLAY_DISKS_KILL:-}" = 1 ]; then
    if [ -n "${REPLAY_DISKS_VICTIM:-}" ]; then
        keeper $$
        frozen_disk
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
    if grep -q " $MNT " /proc/mounts || [ -e "$IMAGE" ] || [ -n "$(losetup -j "$IMAGE")" ]; then fail "a killed script left its image behind"; fi
    pass "a killed script leaves no mount, no loop device and no image"
    exit 0
fi

keeper $$
trap clean EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
frozen_disk
code=0
python3 -B -u tools/e2e/replay_disks.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "replay_disks: see above"
pass "replay_disks"
