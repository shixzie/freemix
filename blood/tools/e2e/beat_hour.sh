#!/bin/sh
# VJ-003. beat_launch.sh for an hour, at 30 and at 30000/1001 frames per second, both at once: a Cut and a cue about every minute,
# each on the very frame of a grid that is computed from the first beat alone. BEAT_PROOF_SECONDS sets another length.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
export BEAT_PROOF_SECONDS="${BEAT_PROOF_SECONDS:-3600}"
work=$FM_WORK
mkdir "$work/whole" "$work/fraction"
FM_WORK="$work/whole" BEAT_FPS=30 python3 -B -u tools/e2e/beat_launch.py >"$work/whole.log" 2>&1 &
whole=$!
FM_WORK="$work/fraction" BEAT_FPS=30000/1001 python3 -B -u tools/e2e/beat_launch.py >"$work/fraction.log" 2>&1 &
fraction=$!
trap 'kill "$whole" "$fraction" 2>/dev/null || true; wait; exit 143' INT TERM
code=0
wait "$whole" || code=1
wait "$fraction" || code=1
for name in whole fraction; do
    echo "== $name"
    tail -n 25 "$work/$name.log"
done
[ "$code" = 0 ] || fail "beat_hour: see above"
pass "beat_hour"
