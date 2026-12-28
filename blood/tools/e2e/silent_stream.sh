#!/bin/sh
# A real daemon plays cameras without a microphone: one over RTSP (mediamtx), one over HTTP, and one at a dedicated
# SRT input where FFmpeg has SRT. Their pictures move on
# Program, the sound is silence, and the input says why. The same address with sound has it, from one connection, and a
# camera that comes back with a microphone is heard. Needs the built freemixd and freemix-cli.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -u tools/e2e/silent_stream.py "$FM_BIN" "$FM_WORK" || fail "silent_stream: see above"
pass "silent_stream"
