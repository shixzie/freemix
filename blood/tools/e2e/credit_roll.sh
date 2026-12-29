#!/bin/sh
# GX-003 in the real daemon: a title whose ticker rolls upward is taken on air over black and Program is recorded, at 59.94,
# 29.97 and 25 frames a second. The letters have an outline and a shadow. The recording shows where the text comes in, how far it moves in each picture and what is
# left at its end. A client is told that a roll has ended while its overlay is still on.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/credit_roll.py || fail "a credit roll of a real daemon"
echo "PASS credit_roll"
