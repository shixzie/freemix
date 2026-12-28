#!/bin/sh
# Replay from recordings in the real daemon (OR-004, OR-013, OR-016). Three cameras send H.264 over RTMP to a real
# server with the wall clock's frame number in the picture. Two are ISO recorded and one is stored as it comes.
# Tagged events become a reel with music; the export, its records and its cut list are judged from outside,
# and the reel is built again from the cut list and the camera files alone.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
. tools/e2e/otio.sh
"$OTIO_PYTHON" -B -u tools/e2e/replay_export.py || fail "replay_export: see above"
pass "replay_export"
