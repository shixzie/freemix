#!/bin/sh
# SMPTE timecode in the sound of an input drives a real daemon: a timed start, the recording's timecode, the loss
# of the signal and the timecode output. The judge is ltcdump, on the very sound that the daemon recorded.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3; ltc_tools.sh builds ltcgen and ltcdump if they are missing.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
LTC_TOOLS=${LTC_TOOLS:-/root/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || fail "ltcgen and ltcdump cannot be built"
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
python3 -B tools/e2e/ltc_daemon.py "$@"
