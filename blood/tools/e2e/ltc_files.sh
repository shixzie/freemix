#!/bin/sh
# SMPTE linear timecode against another maker's tools (ltcgen and ltcdump of ltc-tools, on libltc), both ways.
# Needs both in $LTC_TOOLS (default /root/ltc-tools/bin; no Debian package has them any more, so they are built from source).
. tools/e2e/lib.sh
need ffmpeg python3
need_binary ltc-probe
LTC_TOOLS=${LTC_TOOLS:-/root/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
python3 -B tools/e2e/ltc_files.py
