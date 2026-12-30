#!/bin/sh
# Sound and pictures of SRT inputs on Program (IN-017). The daemon calls a stream that runs all the time and so joins it between
# two key frames, where the sound comes long before the first picture; and one encoder calls the daemon's own listener. The
# recording of Program is judged as in rtmp_reconnect.sh: numbered pictures, and a tone that changes on each second.
# Then the sender is paused four times, and the daemon must still join it once more: each time its queue runs dry it asks for
# more pictures before it starts. The delay of each join is judged against the first.
#   SRT_JOINS=6              times that the daemon joins the running stream before the pauses
# Then two encoders falter while they are on Program, one that stands still for 200 ms (SIGSTOP) and one that loses four packets
# of its sound. For 20 s after that no change of the tone may be more than 20 ms from where it was before. If one is, and the
# sending side was late by itself for longer than the pause, that is no pass and no failure: the script ends with 75.
#   SRT_JOINS=4              times that the daemon joins the running stream
#   SRT_GOP=120              pictures from one key frame to the next, 4 s as with an encoder left to itself; 300 lets the daemon
#                            wait for a key frame longer than its sound waits for pictures
#   SRT_PAUSE=0.2            seconds that the encoder stands still
#   RTMP_BREAK=sound         sends the sound 200 ms early: the run must then fail
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with libx264 and SRT, srt-live-transmit and python3.
# The times are those of a machine that is not busy with other work: run it in the quiet slot.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_ffmpeg srt
need_binary freemixd
need_binary freemix-cli
command -v srt-live-transmit >/dev/null || lacks_packages srt-tools
code=0; python3 -B -u tools/e2e/srt_sync.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "srt_sync: see above"
pass "srt_sync"
