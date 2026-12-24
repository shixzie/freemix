#!/bin/sh
# A replay on Program shows every picture as often as its speed says (OR-013): each once at 100 %, each twice at 50 %,
# every second one at 200 %. A camera sends the wall clock's frame number in the picture; the real daemon captures it,
# plays it from a deck on Program and records Program. The recording is compared with the camera's own file.
# The show and the replay worker tick by clocks that begin at different moments, so the daemon is started many times.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/replay_speed.py || fail "replay_speed: see above"
pass "replay_speed"
