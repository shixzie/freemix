#!/bin/sh
# VJ-001, 002, 004, 006. One recorded scene, one plain sample per missed turn.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe cc
need_binary freemixd
need_binary freemix-cli
need_binary freemix-fx-host
python3 -B -u tools/e2e/visual_plugins.py || fail "visual plug-ins on Program"
pass "visual_plugins"
