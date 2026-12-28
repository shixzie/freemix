#!/bin/sh
# The real daemon's SRT inputs and outputs against peers that are not FreeMix: libsrt's own
# srt-live-transmit, MediaMTX and plain FFmpeg. Reconnects in every role, AES 128, 192 and 256 as
# seen on the wire, wrong passphrases, "#!::" stream IDs, HEVC, and UHD. While all that runs, the
# arguments and environment of every child are searched for the secrets. Linux x86-64 or arm64, as root for apt.
#   SRT_ROUNDS=3
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe curl
need_ffmpeg srt
need_binary freemixd
if ! command -v srt-live-transmit >/dev/null; then
    n=0
    until { apt-get update -qq && apt-get install -y -qq srt-tools; } >"$FM_WORK/apt.log" 2>&1; do
        n=$((n + 1)); [ "$n" -lt 10 ] || fail "cannot install srt-tools: $(tail -n 2 "$FM_WORK/apt.log")"
        sleep 6
    done
fi
. tools/e2e/url_server.sh
i=0
while [ "$i" -lt "${SRT_ROUNDS:-3}" ]; do
    i=$((i + 1)); mkdir "$FM_WORK/round$i"
    python3 tools/e2e/srt_daemon.py "$FM_BIN/freemixd" "$FM_WORK/round$i" "$FM_WORK/mediamtx/mediamtx" || fail "SRT with independent peers, round $i"
    pass "SRT with independent peers, round $i"
done
