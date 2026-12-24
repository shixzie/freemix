#!/bin/sh
# What Program shows at the takes that must seek a movie somebody still sees (IN-003, OR-015): Start while the
# playlist is stopped, and one movie twice in a row. Real daemon, clips, decoders and recording; judged by picture.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/schedule_takes.py
