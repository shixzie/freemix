#!/bin/sh
# The true-peak ceilings of a running show (AU-005): changed on air for the recording and the stream apart, by CLI and by
# agent, from a project that had none. A steady tone shows the gain of every millisecond. Then the limiter of Master holds
# the peaks between the samples when it is told to. FM_RUNS (3) times. Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
python3 -B tools/e2e/ceiling_live.py
