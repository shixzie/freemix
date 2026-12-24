#!/bin/sh
# The true-peak ceiling of recordings and streams in the real daemon (AU-005), on sound made to break it: peaks between the
# samples, square waves, clipped noise and random full-scale samples. FFmpeg's ebur128 is the judge.
# FM_RUNS (3) times. Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
python3 -B tools/e2e/ceiling_daemon.py
