#!/bin/sh
# ProRes and 10-bit DNxHR recordings in a .mov on the real daemon: the encoder is killed, the disk runs out of room and the spare
# one takes over, the daemon is killed, the end of the last file is torn off and the next launch mends it. After each, the pictures
# that the files hold and those that are gone are counted, and each picture says which one of the show it is.
#   record_movie.sh [prores|dnxhr-hqx ...]     both without one
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 mount
need_binary freemixd
need_binary freemix-cli
[ "$(id -u)" = 0 ] || lacks "root: it mounts a small disk"
python3 -B tools/e2e/record_movie.py "${@:-both}"
