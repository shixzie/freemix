#!/bin/sh
# Playlist files as Windows programs write them, into a media list of a real daemon and out again (IN-006).
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/list_files.py
