#!/bin/sh
# Three inputs on the real daemon, read back from the recording of Program: a frozen movie and sound on release (SW-016), the
# Program feed on Program itself (IN-024), and a slideshow: order, how long each slide stays, and a new list while it is on
# air, first in another order, then shorter (IN-009).
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/inputs_daemon.py
