#!/bin/sh
# Production clocks that a real recorder, a real movie and a real replay deck drive (SW-013), timers through kill -9, and the
# playlist's relative start, loop, pause, next and previous on the same daemon, also through kill -9 while paused (OR-015).
# `clock_daemon.sh restarts [ROUNDS]` instead kills and starts the daemon 20 times while a timer runs and asks for the clocks
# before anything else: the first answer often comes before the first frame.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/clock_daemon.py "$@"
