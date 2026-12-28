#!/bin/sh
# Five streams (as many as a project takes) and the recording of Program run in the real daemon, and then one
# receiver stops reading. The daemon's own frame times before and after say what that costs the show thread.
# On 2026-12-24 it cost 3.1 ms a frame in the middle: this fails until the encoders' pipes leave the show thread.
# No streaming service is contacted. Linux x86-64 or arm64, as root for apt; an optimised daemon on a quiet machine.
#   STREAM_SECONDS=40  STREAM_SIZE=1280x720  STREAM_BLOCKED_MS=1
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe curl openssl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
. tools/e2e/stream_receivers_install.sh
. tools/e2e/tls_lab.sh
mkdir "$FM_WORK/certs" "$FM_WORK/run"
(cd "$FM_WORK/certs" && tls_certificates)
python3 -B -u tools/e2e/stream_blocked.py "$FM_WORK/run" "$FM_WORK/mediamtx/mediamtx" "$FM_WORK/certs" || fail "a receiver that stops reading costs the show nothing"
pass "a receiver that stops reading costs the show nothing"
