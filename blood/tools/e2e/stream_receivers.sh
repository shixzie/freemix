#!/bin/sh
# The real daemon's Program at receivers that are not FreeMix, judged from what each of them recorded: MediaMTX
# (RTMP, RTMPS, SRT with a passphrase), nginx with its RTMP module (RTMP, and RTMPS behind nginx's own TLS), libsrt's
# srt-live-transmit, and FFmpeg as RTMP server and SRT listener. Every picture has a number and every second a click,
# so a lost, repeated or late one shows. Then wrong keys, passphrases, certificates and addresses beside a healthy
# stream, and receivers that are killed and come back. No streaming service is contacted. Linux x86-64 or arm64, as root for apt.
#   STREAM_SECONDS=40  STREAM_PARTS="healthy still refused killed"
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe curl openssl
need_ffmpeg srt tls
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
. tools/e2e/stream_receivers_install.sh
. tools/e2e/tls_lab.sh
mkdir "$FM_WORK/certs" "$FM_WORK/run"
(cd "$FM_WORK/certs" && tls_certificates)
python3 -B -u tools/e2e/stream_receivers.py "$FM_WORK/run" "$FM_WORK/mediamtx/mediamtx" "$FM_WORK/certs" ${STREAM_PARTS:-} || fail "streams at independent receivers"
pass "streams at independent receivers"
