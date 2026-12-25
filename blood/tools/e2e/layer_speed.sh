#!/bin/sh
# Times 8-bit scenes of one to four graded layers at 1920x1080 in a release
# build. Numbers count only on an idle machine, so it waits for that and prints
# how busy the machine was. Needs blood alone.
set -u
: "${FM_WORK:?}"
. tools/e2e/deep_speed_lib.sh
machine
OUT="$FM_WORK/layers.txt"
rm -f "$OUT"
build_test pkgs/live_video "layer bench: scenes"
quiet
FM_LAYER_BENCH="$OUT" run_test pkgs/live_video "layer bench: scenes"
busy "after"
cat "$OUT" 2>/dev/null || { tail -n 30 "$FM_WORK/test.log" | cut -c1-400; echo "FAIL layer_speed"; exit 1; }
echo "PASS layer_speed"
