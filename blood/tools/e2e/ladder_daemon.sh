#!/bin/sh
# An adaptive HLS ladder from the real daemon while it records: 1080p, 720p, 480p and sound alone,
# read over HTTP through its master playlist. One encoder is killed and must return alone.
# Prints one PASS per round and the processor time of every encoder. Linux; 16 cores or more.
#   LADDER_ROUNDS=3   LADDER_SECONDS=30
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_ffmpeg srt
need_binary freemixd
i=0
while [ "$i" -lt "${LADDER_ROUNDS:-3}" ]; do
    i=$((i + 1)); mkdir "$FM_WORK/round$i"
    python3 -I tools/e2e/ladder_daemon.py "$FM_BIN/freemixd" "$FM_WORK/round$i" "${LADDER_SECONDS:-30}" || fail "adaptive ladder, round $i"
    pass "adaptive ladder, round $i: aligned, honest rates, one lost rendition returned alone, recording whole"
done
