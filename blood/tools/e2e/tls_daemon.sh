#!/bin/sh
# Real servers with a good certificate and three bad ones (another host's, self-signed, expired), and a show that
# copies a camera over RTSPS and one over RTMPS and streams over RTMPS. Only the good server may be used, and no
# other may be told the stream key. Once with the installed FFmpeg and once with an 8.1 that checks RTSPS too:
# where the FFmpeg cannot, the show must refuse the RTSPS copy at launch, with the reason.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, openssl, python3, and mediamtx and ffmpeg-8.1 of tools/ci/peers.sh.
# Without the second FFmpeg the installed one is judged, and the end is 77.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl openssl
need_ffmpeg tls
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
. tools/e2e/tls_lab.sh
mkdir "$FM_WORK/certs"
(cd "$FM_WORK/certs" && tls_certificates)
python3 -B -u tools/e2e/tls_daemon.py "$FM_WORK/installed" "" || fail "TLS servers, installed FFmpeg"
want_peer ffmpeg-8.1 ffmpeg.tar.xz
tls_ffmpeg 8.1 "$FM_WORK/f81"
python3 -B -u tools/e2e/tls_daemon.py "$FM_WORK/new" "$FM_WORK/f81/bin" rtsps || fail "TLS servers, FFmpeg 8.1"
pass "TLS: the good server is used, one with a wrong, self-signed or expired certificate learns nothing"
