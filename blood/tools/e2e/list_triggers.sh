#!/bin/sh
# Time triggers on a media list (IN-006, IN-027), judged from the recording of Program. A list of three short clips is on
# Program. One rule cuts away 2 s into each item and one cuts back 10 frames before its end, without a hand on the desk,
# and both do it again when the list starts over.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/list_triggers.py
