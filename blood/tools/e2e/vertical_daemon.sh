#!/bin/sh
# SW-014, SW-015. The quick check exercises both rates and edits the guides live. For the ten-minute measurement
# run directly with FM_VERTICAL_CERT=1 and FM_VERTICAL_RATE=60/1 or 60000/1001.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/vertical_daemon.py || fail "portrait crop, rotation, guides and recording"
pass vertical_daemon
