#!/bin/sh
# SMPTE linear timecode against another maker's tools (ltcgen and ltcdump of ltc-tools, on libltc), both ways.
# Both come from $LTC_TOOLS (default /root/ltc-tools/bin); ltc_tools.sh builds them there if they are missing.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemix-ltc-probe
LTC_TOOLS=${LTC_TOOLS:-/root/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || fail "ltcgen and ltcdump cannot be built"
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
python3 -B tools/e2e/ltc_files.py
