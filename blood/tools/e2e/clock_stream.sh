#!/bin/sh
# The clock of a stream (SW-013) on the real daemon: it starts when the stream is on air, goes on while the receiver is lost and
# found again, stands when the stream is stopped, and starts from zero the next time. The judge is this machine's own clock.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/clock_stream.py
