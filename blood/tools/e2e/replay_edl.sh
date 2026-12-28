#!/bin/sh
# The cut lists of exported reels, read by OpenTimelineIO, which knows nothing of FreeMix (OR-016). At 25, 29.97 drop
# frame, 30, 50 and 59.94 drop frame, the real daemon exports a reel with cuts, a dissolve, slow and reversed clips and
# markers from two recorded cameras. FFmpeg then builds the reel again from the ranges that OpenTimelineIO found and
# the camera files, and both movies must show the same.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3, OpenTimelineIO from tools/ci/peers.sh, and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
. tools/e2e/otio.sh
"$OTIO_PYTHON" -B -u tools/e2e/replay_edl.py || fail "replay_edl: see above"
pass "replay_edl"
