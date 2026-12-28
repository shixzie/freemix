#!/bin/sh
# Quick by default. A certified machine needs the explicit --1080p60 run.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/texture_capacity_tests.py || fail "texture playback judge"
python3 -B tools/e2e/texture_capacity.py "$@" || fail "live HAP playback rehearsal"
