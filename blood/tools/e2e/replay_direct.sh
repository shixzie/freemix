#!/bin/sh
# Direct recordings find their own place in the session (OR-004, OR-013). The real daemon stores the packets of an RTSP
# source, an RTMP source and an RTMP publisher as they come, measures by itself how much later the show had their
# pictures, and replay plays them without any delay stated by an operator. The judge knows the wall-clock frame number
# in every picture and compares with what Program and the cameras' own files show. A source that stands still has to
# stay refused.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/replay_direct.py || fail "replay_direct: see above"
pass "replay_direct"
