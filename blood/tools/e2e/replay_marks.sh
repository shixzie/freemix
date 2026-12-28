#!/bin/sh
# An operator marks out and captures at once, 200 times while two cameras are stored (OR-013): no capture may be refused.
# MARKS_RUNS=200, MARKS_LOADS="0 48" runs it beside so many busy loops. See replay_marks.py.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
for load in ${MARKS_LOADS:-0 $(($(nproc) * 3 / 2))}; do
    MARKS_LOAD=$load python3 -B -u tools/e2e/replay_marks.py || bad=1
done
[ -z "${bad:-}" ] || fail "replay_marks: see above"
pass "replay_marks"
