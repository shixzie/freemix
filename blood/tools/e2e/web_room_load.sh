#!/bin/sh
# What 1, 4 and 16 viewers of the control room cost the real freemixd: bytes, age of the picture and CPU, and then
# the repeated and lost pictures of a recording with FFmpeg's sources and overlays going on and off.
# Viewers are Python clients that ask as the page does. Needs freemixd and freemix-cli in $FM_BIN, ffmpeg and python3.
. tools/e2e/web_lib.sh
web_install ffmpeg ffmpeg
unjudged=0
for part in web_room_load web_room_cost; do
    rm -rf "$FM_WORK/$part"
    mkdir -p "$FM_WORK/$part"
    FM_ROOM_OVERLAY=1 FM_WORK="$FM_WORK/$part" python3 -B "tools/e2e/$part.py" || { [ "$?" -eq 75 ] || exit 1; unjudged=75; }
done
exit "$unjudged"
