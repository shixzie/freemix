#!/bin/sh
# SMPTE linear timecode against another maker's tools (ltcgen and ltcdump of ltc-tools, on libltc), both ways.
# Both come from $LTC_TOOLS, by default ltc-tools of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemix-ltc-probe
LTC_TOOLS=${LTC_TOOLS:-$FM_PEERS/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || exit $?
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
python3 -B tools/e2e/ltc_files.py
