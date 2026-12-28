#!/bin/sh
# VJ-004, VJ-006. Edit, restart, measure every picture against its stereo block, then clear.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/modulation_daemon.py || fail "live audio and layer modulation"
echo "PASS modulation_daemon"
