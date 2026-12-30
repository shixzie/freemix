#!/bin/sh
# A deck plays an event of a camera file that is still being recorded, on Program and at 100 % (OR-013). Each picture
# must be shown once, and the sound must be the file's: whole, as loud, beginning with the pictures, and no other camera's.
# replay_speed.sh judges the plays from the replay's own store, which is another way through the daemon.
# RECORDED_HOLD=1 holds the deck for a second: the checks must then fail. RECORDED_SIZE=320x180 tries it on a slow build,
# and RECORDED_SIZE=640x360 is for a disk that does not take the 222 MB/s of two raw cameras of 1280x720. Every check and the
# last line say what was used.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
if [ -z "${RECORDED_SIZE:-}" ] && ! grep -aq '\.relr\.dyn' "$FM_BIN/freemixd"; then
    fail "replay_recorded needs an optimised build: a development build shows pictures late, which says nothing about the product"
fi
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/replay_recorded.py || fail "replay_recorded: see above"
pass "replay_$(cat "$FM_WORK/form")"
