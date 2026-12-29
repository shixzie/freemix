#!/bin/sh
# VJ-003. Every marked take in a real recording, against an independent
# rational beat grid. Use BEAT_PROOF_SECONDS=3600 for the hour-long run.
# A client that stays connected must show the daemon's Program after each launch,
# and a crash after a launch must open on it. BEAT_PART=crash runs only the last.
# BEAT_FPS=30000/1001 selects a fractional frame clock.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
code=0
python3 -B -u tools/e2e/beat_launch.py || code=$?
[ "$code" != 77 ] || exit 77 # It cannot judge, and has said why.
[ "$code" = 0 ] || fail "beat_launch: see above"
pass "beat_launch"
