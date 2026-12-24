#!/bin/sh
# Where the timecode decoder locks: speeds of 25 to 400 % in both directions, wow and flutter, a shuttle wheel, levels,
# offsets, hum, clipping and sample rates, on sound that ltcgen made. Prints a table and holds it to limits.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemix-ltc-probe
LTC_TOOLS=${LTC_TOOLS:-/root/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || fail "ltcgen and ltcdump cannot be built"
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
python3 -B tools/e2e/ltc_range.py "$@"
