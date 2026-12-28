#!/bin/sh
# GX-011 in the real daemon: an agent gives a scene's layers an ease-in-out and a Back-Out move, each between two keys,
# while the show records. Where the layers are in the recording is measured against the published curves. The keys read
# back as they were sent, and again after a restart. A daemon that knows only straight lines refuses the change.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
python3 tools/e2e/layer_curve_daemon.py || fail "curves of a layer's position in a real daemon"
echo "PASS layer_curve_daemon"
