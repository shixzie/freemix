#!/bin/sh
# A recording whose disk is gone after a crash: the log, the statistics row, the alert and `freemix-cli recordings list` all say one.
# It is given up and taken back while the daemon runs, and the count follows within two minutes. Then the disk is back and a new launch
# repairs the recording, whole. Moves folders and mounts nothing.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264 and python3.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/recordings_open.py || fail "recordings_open: see above"
pass "recordings_open"
