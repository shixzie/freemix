#!/bin/sh
# An operator marks out and captures at once, 200 times while two cameras are stored (OR-013): no capture may be refused.
# MARKS_RUNS=200, MARKS_LOADS="0 48" runs it beside so many busy loops. See replay_marks.py.
# MARKS_SHOW=640x360@30 runs it at this size and rate, for a disk that does not take the 222 MB/s of two raw cameras of
# 1280x720 at 30. Every check and the last line say what was used.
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
pass "replay_marks $(cat "$FM_WORK/form")"
