#!/bin/sh
# Eight 1080p Stingers of two seconds in the real daemon, none of them whole in memory. FFmpeg makes the clips with
# the picture's number and the slot in the picture; the judge reads them back from the daemon's own recording and
# compares with the session manifest, which says on which frame each take switched the source. Also: a retake at once, a decoder
# that is stopped in the middle of a take, a file that is replaced, and the memory before and after.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and Linux's /proc.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/stinger_paging.py || fail "stinger_paging: see above"
pass "stinger_paging"
