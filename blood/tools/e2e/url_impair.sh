#!/bin/sh
# Plays rtsp, rtmp, hls, srt, http, udp, rtp and tcp through a bad network: loss, jitter, reordering, a blackout,
# a sender that restarts and one that stalls. Needs the built freemix-source-probe, ffmpeg and python3.
# The kernel here has no netem, so a proxy damages datagrams one by one; for TCP it adds the waits that
# retransmission would. FM_ONLY=rtmp,hls limits the transports; url_impair.py has their names.
. tools/e2e/lib.sh
need python3
need ffmpeg
case "${FM_ONLY:-srt}" in *srt*) need_ffmpeg srt ;; esac
need_binary freemix-source-probe
. tools/e2e/url_server.sh
python3 -u tools/e2e/url_impair.py "$FM_BIN/freemix-source-probe" "$FM_WORK" "${FM_ONLY:-}" || fail "url_impair: see above"
pass "url_impair"
