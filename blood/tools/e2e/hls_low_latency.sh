#!/bin/sh
# How late a camera is in hls.js in a real Chromium, for the same show as an ordinary HLS stream and as a low-latency
# one: the pictures carry the time they were made, and that is read back from the page's own picture. The show is then
# killed and launched again, and the low-latency player must go on without a fatal error to the end of the stream.
# Fails when the low-latency stream is not under LOW_MOST_MS from Program to the page, or not well before the other.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264 and SRT, chromium, python3 and hls-js of tools/ci/peers.sh.
#   LOW_MOST_MS=2000
. tools/e2e/lib.sh
need ffmpeg python3 curl chromium
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/chromium_start.py --place || exit 77
hls=1.7.5
peer_file hls-js hls.tgz
mkdir "$FM_WORK/hlsjs" "$FM_WORK/show"
tar xzf "$PEER_FILE" -C "$FM_WORK/hlsjs" package/dist/hls.min.js || fail "cannot unpack hls.js"
python3 -B -u tools/e2e/hls_low_latency.py "$FM_WORK/show" "$FM_WORK/hlsjs/package/dist/hls.min.js" "${LOW_MOST_MS:-2000}" || fail "low-latency HLS"
pass "low-latency HLS in hls.js $hls: under ${LOW_MOST_MS:-2000} ms from Program to the page, and through a killed show"
