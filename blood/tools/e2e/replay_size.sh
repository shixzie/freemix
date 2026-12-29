#!/bin/sh
# Stored cameras and a playing deck at full size (OR-013, OR-016): 1080p60 with one camera, 1080p30 with one and two. Prints
# frame work, threads, memory and what the disk has to write, and judges every picture of the play. See replay_size.py.
# The cases write 222, 249, 498 and 498 MB/s, and a smaller one than these shows nothing of a full size.
#   SIZE_CASES="1920x1080p60x1" picks. The figures count only on a quiet machine with an optimised build.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/replay_size.py ${SIZE_CASES:-1280x720p30x2 1920x1080p30x1 1920x1080p30x2 1920x1080p60x1} || fail "replay_size: see above"
pass "replay_size $(cat "$FM_WORK/form")"
