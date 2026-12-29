#!/bin/sh
# VJ-003. beat_launch.sh for an hour, at 30 and at 30000/1001 frames per second, both at once: a Cut and a cue about every minute,
# each on the very frame of a grid that is computed from the first beat alone, and the frames against this machine's monotonic
# clock. BEAT_PROOF_SECONDS sets another length; from 60 on the clock is judged. Ends with 77 if a recorder lost a picture.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/real_time_tests.py || fail "the judge does not see what it must see"
export BEAT_PROOF_SECONDS="${BEAT_PROOF_SECONDS:-3600}"
work=$FM_WORK
mkdir "$work/whole" "$work/fraction"
FM_WORK="$work/whole" BEAT_FPS=30 python3 -B -u tools/e2e/beat_launch.py >"$work/whole.log" 2>&1 &
whole=$!
FM_WORK="$work/fraction" BEAT_FPS=30000/1001 python3 -B -u tools/e2e/beat_launch.py >"$work/fraction.log" 2>&1 &
fraction=$!
trap 'kill "$whole" "$fraction" 2>/dev/null || true; wait; exit 143' INT TERM
one=0
two=0
wait "$whole" || one=$?
wait "$fraction" || two=$?
for name in whole fraction; do
    echo "== $name"
    tail -n 25 "$work/$name.log"
done
# A run that is wrong counts before one that cannot judge.
case "$one $two" in
    "0 0") ;;
    "0 77" | "77 0" | "77 77") exit 77 ;;
    *) fail "beat_hour: see above" ;;
esac
pass "beat_hour"
