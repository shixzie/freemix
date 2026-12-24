#!/bin/sh
# The alerts for a house timecode that is lost, and for one that comes back somewhere else (RC-015), on the real daemon:
# the LTC in the sound of an input stops and returns twice, the second time five seconds ahead. Read in the CLI's alerts and
# stats, in the agent's methods and on the web status page, in English, Spanish and Arabic.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
LTC_TOOLS=${LTC_TOOLS:-/root/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || fail "ltcgen and ltcdump cannot be built"
python3 -B tools/e2e/ltc_alerts.py
