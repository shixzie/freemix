#!/bin/sh
# A 10-bit stream through every stage that once cut a linear show to 8 bits: a network input, a
# live delay, Program with a 10-bit recording, and a 10-bit key and fill. The stream is a ramp of
# all 877 luma levels; the levels left in each file are counted. The same show without
# --linear-video is the control and must lose them.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
python3 -I tools/e2e/deep_islands.py "$FM_BIN/freemixd" "$FM_WORK" || fail "10 bits from a stream to the files"
pass "10 bits from a stream to the files"
