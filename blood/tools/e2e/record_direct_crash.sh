#!/bin/sh
# What a launch says of the recordings that a crash left open, when a camera is stored as it comes (--record-direct) and another one
# is published (--rtmp-record), each in a folder of its own. The daemon is killed and started again with the same command: all is
# mended and nothing is called open. Then the camera's disk is gone: that is said, once and last. Then it is back: mended, and silence.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/record_direct_crash.py || fail "record_direct_crash: see above"
pass "record_direct_crash"
