#!/bin/sh
# Opens streams of a real server (mediamtx) that ask for a login: rtsp basic and digest, rtsps, rtmp and
# rtmps tokens, hls, srt stream IDs with a passphrase. Every ffmpeg and ffprobe that the reader starts notes its
# arguments and environment before it runs. The login may be in none of these notes and in nothing the reader
# says. Needs the built freemix-source-probe.
. tools/e2e/lib.sh
need python3 ffmpeg
need_ffmpeg srt tls
command -v openssl >/dev/null 2>&1 || { apt-get update && apt-get install -y openssl; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install openssl"
need_binary freemix-source-probe
. tools/e2e/url_server.sh
python3 -u tools/e2e/url_login.py "$FM_BIN/freemix-source-probe" "$FM_WORK" || fail "url_login: see above"
pass "url_login"
