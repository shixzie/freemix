#!/bin/sh
# Real publishers against the daemon's own RTMP and SRT listeners (IN-016). FFmpeg sends 30 even pictures a second with a
# number in each and a tone without a pause. The daemon's own file of each input must show every picture once, no step of
# more than one picture left out, and no silence. Three starts, because a fault here differs from start to start;
# LISTENER_STARTS=10 for a count.
# Real time decides, so it needs a RELEASE daemon and a machine alone: say FM_BUILD=release. Without that, or with other work
# on the machine, it prints what it saw and ends with "NO VERDICT" and exit 75, whether the checks passed or not.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264 and SRT, and python3.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
code=0; python3 -B -u tools/e2e/listener_cadence.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "listener_cadence: see above"
pass "listener_cadence"
