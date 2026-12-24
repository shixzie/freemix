#!/bin/sh
# Times the linear (10-bit) renderer in a release build and prints one table per
# picture size. Numbers count only on an idle machine, so it waits for that and
# prints how busy the machine was. Needs blood; FM_DEEP_PART picks a part.
set -u
: "${FM_WORK:?}"
. tools/e2e/deep_speed_lib.sh
machine
OUT="$FM_WORK/stages.txt"
rm -f "$OUT"
build_test pkgs/live_video "deep bench: times each stage"
quiet
FM_DEEP_BENCH="$OUT" run_test pkgs/live_video "deep bench: times each stage"
busy "after"
cat "$OUT" 2>/dev/null || { tail -n 30 "$FM_WORK/test.log"; echo "FAIL bench"; exit 1; }
echo "PASS bench"
