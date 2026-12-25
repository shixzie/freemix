#!/bin/sh
# What a delay of 30 s costs at 1080p30 (IN-022): the show's own count of late ticks and the memory of the process, first without
# a delay and then with one, each while Program is recorded. Needs about 12 GiB of free memory; numbers count from a machine
# that runs nothing else.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/delay_load.py
