#!/bin/sh
# ProRes and 10-bit DNxHR recordings in a .mov on the real daemon: the encoder is killed, the disk runs out of room and the spare
# one takes over, the daemon is killed, the end of the last file is torn off and the next launch mends it. After each, the pictures
# that the files hold and those that are gone are counted, and each picture says which one of the show it is.
# The small disk is a private mount: FM_E2E_SUDO_MOUNT=1, see own_mount.sh. Without it all but the change of disks is judged.
#   record_movie.sh [prores|dnxhr-hqx ...]     both without one
#   record_movie.sh 1080|720 [CODEC FPS [SECONDS]]
#                                              large and without faults: every picture counted, none repeated, no cut, and what the
#                                              recorder costs the show. dnxhr-hqx at 60 without a codec. Needs a quiet machine, not root.
. tools/e2e/lib.sh
. tools/e2e/own_mount.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
case "${1-}" in 1080|720)
    python3 -B tools/e2e/record_movie_large.py "$@"
    exit ;;
esac
mkdir -p "$FM_WORK/small"
own_mount tmpfs 900 "$FM_WORK/small" -- tools/e2e/record_movie.sh "$@"
SMALL_DISK="${OWN_MOUNT:+$FM_WORK/small}" python3 -B tools/e2e/record_movie.py "${@:-both}"
[ -n "$OWN_MOUNT" ] || lacks "a small disk for the change of disks ($OWN_MOUNT_WHY); all else passed"
