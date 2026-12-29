#!/bin/sh
# How late an SRT camera is on Program, hop by hop: pictures carry the time they were made, and that is read again
# after the receiving FFmpeg alone, with the show's own arguments, and from the show's Program. Its queue is read from
# the status. Fails when Program is later than the latency that was asked for by more than SRT_LATE_MS, or when anything arrived damaged.
# A third show gets its camera over a way that loses packets, for 0.6 s all of them at a latency of 0.3 s: what SRT can
# repair must do no damage, and packets lost for good must be counted. SRT_LOSS_SPOILED=1 shows that this can fail.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264 and SRT, and python3.   SRT_LATE_MS=800
. tools/e2e/lib.sh
need ffmpeg python3
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/srt_latency.py "$FM_WORK" "${SRT_LATE_MS:-800}" || fail "SRT latency"
pass "SRT latency: Program is late by what was asked for and a bounded rest"
