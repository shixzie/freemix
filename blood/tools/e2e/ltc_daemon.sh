#!/bin/sh
# SMPTE timecode in the sound of an input drives a real daemon: a timed start, the recording's timecode, the loss
# of the signal and the timecode output. The judge is ltcdump, on the very sound that the daemon recorded.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3, and ltc-tools of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
LTC_TOOLS=${LTC_TOOLS:-$FM_PEERS/ltc-tools/bin}
export LTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || exit $?
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
python3 -B tools/e2e/ltc_daemon.py "$@"
