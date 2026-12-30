#!/bin/sh
# A real RTMP publisher (FFmpeg) that is killed and comes back, against the daemon's own listener (IN-016). Its input is on
# Program all the time, and the recording of Program is judged: every picture carries the number of the moment it was made
# and the mark of its connection, and the tone changes on each whole second of the stream. Before the last return the publisher
# is paused three times: each time its queue runs dry the daemon asks for more pictures before it starts, and the next
# publisher must still come on air. Last come three publishers whose sound has no pictures: none at all, announced and never
# sent, and pictures that stop.
#   RTMP_RETURNS=5           times that the publisher is killed and started again
#   RTMP_HOLD_S=7            seconds that each connection stays; more for a long session
#   RTMP_BREAK=sound         sends the sound 200 ms early: the run must then fail
# The times are those of a machine that is not busy with other work: run it in the quiet slot.
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with libx264 and RTMP, and python3. No root.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_ffmpeg rtmp
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/rtmp_reconnect.py || fail "rtmp_reconnect: see above"
pass "rtmp_reconnect"
