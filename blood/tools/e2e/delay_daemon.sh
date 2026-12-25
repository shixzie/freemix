#!/bin/sh
# A delayed input on the real daemon (IN-022), judged from the recording of Program: delays of 1, 5 and 30 s counted in frames,
# sound against its picture, freeze, loop, a clip of the last seconds, refusals, the memory against the estimate that
# `freemix-cli live-delay-estimate` gives beforehand, and the same with a stream from the network.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/delay_daemon.py
