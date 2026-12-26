#!/bin/sh
# SW-018 in the real daemon: a scene marked "Precompose" and its unmarked twin are recorded side by side while what they
# show is changed, and the two recordings are the same picture for picture. The statistics show what it holds.
#   PRECOMPOSE_SPEED=3   instead: what a 1080p60 frame costs without and with the mark, so many turns of each
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 tools/e2e/precompose_daemon.py || fail "precomposed scenes of a real daemon"
echo "PASS precompose_daemon"
