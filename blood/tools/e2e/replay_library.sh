#!/bin/sh
# Ten thousand replay events in the real daemon (OR-013): what adding one costs at the start and at the end, how fast a
# page is read, filters, undo, an agent's page, and all of it again after SIGKILL. FM_LIBRARY_EVENTS sets another number.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/replay_library.py || fail "replay_library: see above"
pass "replay_library"
