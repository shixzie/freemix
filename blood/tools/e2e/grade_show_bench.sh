#!/bin/sh
# Times a 1080p frame of a scene whose layer has a still or a keyed grade, in a
# release build of the live renderer. "one thread" is how 8-bit grades were
# drawn before they were shared over the task pool. Needs blood.
set -u
: "${FM_WORK:?}"
. tools/e2e/deep_speed_lib.sh
machine
OUT="$FM_WORK/grade.txt"
build_test pkgs/live_video "grade rows: times a frame"
quiet
FM_GRADE_BENCH="$OUT" run_test pkgs/live_video "grade rows: times a frame"
busy "after"
cat "$OUT" 2>/dev/null || { tail -n 30 "$FM_WORK/test.log"; echo "FAIL bench"; exit 1; }
echo "PASS grade_show_bench"
