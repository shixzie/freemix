#!/bin/sh
# A recorder whose encoder falls behind, or dies, on the real daemon: the take goes on in a new file, the cut file plays up to
# its cut, the hole between the files is the one the daemon tells, and sound and picture stay together in the new file.
#   recorder_late.sh          the encoder is stopped, then another one killed: the same on every machine
#                             and the same for the recording of one camera beside Program;
#                             a daemon that ends while a recording waits for its next file counts the wait in its closing log
#                             and a full disk ends a recording until there is room again. That disk is a private mount:
#                             FM_E2E_SUDO_MOUNT=1, see own_mount.sh. Without it all but this is judged.
#   recorder_late.sh load     two 1080p recordings beside busy programs on few cores, LATE_RUNS times (3). Its numbers need quiet.
#   LATE_CORES=4 LATE_HOGS=16 LATE_SECONDS=60
. tools/e2e/lib.sh
. tools/e2e/own_mount.sh
need ffmpeg ffprobe python3
[ "${1:-}" = load ] || need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
if [ "${1:-}" = load ]; then
    python3 -B tools/e2e/recorder_late.py load
    exit
fi
mkdir -p "$FM_WORK/small"
own_mount tmpfs 700 "$FM_WORK/small" -- tools/e2e/recorder_late.sh "$@"
SMALL_DISK="${OWN_MOUNT:+$FM_WORK/small}" python3 -B tools/e2e/recorder_late.py stopped
[ -n "$OWN_MOUNT" ] || lacks "a small disk to fill ($OWN_MOUNT_WHY); all else passed"
