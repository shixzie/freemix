#!/bin/sh
# Slideshows on the real daemon (IN-009), judged from the recording of Program: fades and moves picture by picture, shuffled
# passes, a presenter without small pictures, a listener who hears of ten turns, and a folder of 10,000 pictures that changes while it is on air.
# FM_SLIDES=big runs the last case alone, FM_SLIDES_CANVAS=1920x1080 in that size.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/slides_daemon.py
