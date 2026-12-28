#!/bin/sh
# A damaged stream on an SRT input (IN-017, F118). The daemon calls a sender that sends one stream twice: whole, and with 5 % of
# its transport packets missing, as after losses that SRT could not repair in time. The input must go on on its one connection,
# and its count of received bytes must be that of the stream.
#   SRT_LOSS=5               per cent of the packets that are missing
#   SRT_SEED=1               which ones
# FFmpeg 9.1 stops for good on such a stream if the daemon counts it by a copy in front of the decoder; 7.1.5 does not. So only a
# run with FFmpeg 8.1 or newer WITH SRT says anything about that. The first line tells which one ran.
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with libx264 and SRT, srt-live-transmit and python3.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 srt-live-transmit
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/srt_loss.py || fail "srt_loss: see above"
pass "srt_loss"
