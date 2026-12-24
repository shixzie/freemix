#!/bin/sh
# The real daemon plays an RTSP camera that asks for a login (mediamtx, digest). The login is then searched
# for in /proc, every answer, the log, the project, the journal of a killed daemon and a support bundle.
# Needs the built freemixd and freemix-cli.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -u tools/e2e/url_secret_daemon.py "$FM_BIN" "$FM_WORK" || fail "url_secret_daemon: see above"
pass "url_secret_daemon"
