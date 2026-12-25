#!/bin/sh
# Media lists on the real daemon (IN-006), judged from the recording of Program: in and out marks and boundaries frame by frame,
# a transition of its own for each item, shuffled passes across a restart, Auto First, and files whose stated length is wrong.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/list_daemon.py
