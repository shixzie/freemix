#!/bin/sh
# Fade to Black of a real daemon in an 8-bit show, judged from the recording: every picture on the way to black is
# darker than the one before by the share of time that passed, and the way back is the same in reverse. A second output
# is first left out, and stays live, and then fades in a length of its own. It wants a quiet machine: where the daemon
# says that it repeated pictures, and those can be the reason that a time is off, it ends with "NO VERDICT" and exit 75,
# no pass. A time that is off by more than they explain fails.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
code=0
python3 tools/e2e/fade_daemon.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "Fade to Black of a real daemon"
echo "PASS fade_daemon"
