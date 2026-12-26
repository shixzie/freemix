#!/bin/sh
# Stills of Program against a lossless recording of Program (SW-016), byte for byte, on the real daemon.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/still_daemon.py
