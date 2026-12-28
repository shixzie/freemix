#!/bin/sh
# How soon an event that ends now can be played (OR-013), with four cameras recorded in the real daemon: 100 events,
# each asked for the moment that is on air. Afterwards the camera files must be what they always were: one fragment
# for each key frame, every picture once, and what replay played from the newest second the same as in the file.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/replay_now.py || fail "replay_now: see above"
pass "replay_now"
