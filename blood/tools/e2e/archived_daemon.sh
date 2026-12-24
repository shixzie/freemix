#!/bin/sh
# Old assets in a running show (IN-030): a WPF title with program code and outside references, a Flash movie and a
# Flash video go through freemix-cli into a project; the real daemon draws and plays them, and its recording is judged.
# What the files point at is a server of this script, which nobody may call.
# Needs freemixd and freemix-cli in $FM_BIN, python3 and FFmpeg.
. tools/e2e/lib.sh
need_binary freemixd
need_binary freemix-cli
need python3 ffmpeg ffprobe
python3 -B tools/e2e/archived_daemon.py || fail "old assets in a running show"
pass "archived_daemon"
