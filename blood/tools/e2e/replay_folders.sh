#!/bin/sh
# A deck that plays from a camera's own folder (--replay-camera-dir) shows every picture and has all its sound (OR-012,
# OR-013). The worker waits for such a folder only so long in a second, and a healthy disk must never feel that limit.
# FOLDERS_CASES picks from: one, three launches of replay_speed.py with a folder for each camera; two, with two decks that
# play at once from one folder that is recorded, where each read takes 4 ms longer: more than 400 ms of reads in a second,
# which the script shows from the log of these reads. Both cameras must be recorded meanwhile without losing a picture.
# FOLDERS_SHOW=1920x1080@60 plays both at this size and rate, and `two` without longer reads, on a machine that can draw and
# record such a show. FOLDERS_SHOW=640x360@30 FOLDERS_READ_US=4000 is for a disk that does not take the 222 MB/s of two raw
# cameras of 1280x720 at 30. Every check and the last line say what was used.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3, cc and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl cc
need_binary freemixd
need_binary freemix-cli
# As in replay_speed.sh: a development build shows pictures late. FOLDERS_ANY_BUILD=1 only tries the script.
if [ -z "${FOLDERS_ANY_BUILD:-}" ] && ! grep -aq '\.relr\.dyn' "$FM_BIN/freemixd"; then
    fail "replay_folders needs an optimised build: this freemixd is a development build, so nothing was judged"
fi
. tools/e2e/url_server.sh
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
python3 -B -u tools/e2e/replay_folders.py ${FOLDERS_CASES:-two one} || fail "replay_folders: see above"
pass "replay_folders $(cat "$FM_WORK/form")"
