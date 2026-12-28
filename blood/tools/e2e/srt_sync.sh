#!/bin/sh
# Sound and pictures of SRT inputs on Program (IN-017). The daemon calls a stream that runs all the time and so joins it between
# two key frames, where the sound comes long before the first picture; and one encoder calls the daemon's own listener. The
# recording of Program is judged as in rtmp_reconnect.sh: numbered pictures, and a tone that changes on each second.
#   SRT_JOINS=4              times that the daemon joins the running stream
#   SRT_GOP=120              pictures from one key frame to the next, 4 s as with an encoder left to itself; 300 lets the daemon
#                            wait for a key frame longer than its sound waits for pictures
#   RTMP_BREAK=sound         sends the sound 200 ms early: the run must then fail
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with libx264 and SRT, srt-live-transmit and python3. Root only to install srt-tools where it is missing.
# The times are those of a machine that is not busy with other work: run it in the quiet slot.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
if ! command -v srt-live-transmit >/dev/null; then
    n=0
    until { apt-get update -qq && apt-get install -y -qq srt-tools; } >"$FM_WORK/apt.log" 2>&1; do
        n=$((n + 1)); [ "$n" -lt 10 ] || fail "cannot install srt-tools: $(tail -n 2 "$FM_WORK/apt.log")"
        sleep 6
    done
fi
python3 -B -u tools/e2e/srt_sync.py || fail "srt_sync: see above"
pass "srt_sync"
