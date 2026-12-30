#!/bin/sh
# Times 8-bit scenes of one to four graded layers at 1920x1080 in a release
# build. With --passes it times scenes of 6 to 64 whole layers instead, drawn
# at once and in parts, at 1920x1080 and in UHD. Numbers count only on an idle
# machine, so it waits for that and prints how busy the machine was. Needs
# blood alone.
set -u
: "${FM_WORK:?}"
. tools/e2e/deep_speed_lib.sh
machine
OUT="$FM_WORK/layers.txt"
rm -f "$OUT"
if [ "${1:-}" = --passes ]; then NAME="pass bench: scenes" ASK=FM_PASS_BENCH; else NAME="layer bench: scenes" ASK=FM_LAYER_BENCH; fi
build_test pkgs/live_video "$NAME"
quiet
export "$ASK=$OUT"
run_test pkgs/live_video "$NAME"
busy "after"
cat "$OUT" 2>/dev/null || { tail -n 30 "$FM_WORK/test.log" | cut -c1-400; echo "FAIL layer_speed"; exit 1; }
echo "PASS layer_speed"
