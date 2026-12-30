#!/bin/sh
# Whose sound the clips of a highlight reel play, and long reels (OR-013), in the real daemon. Three cameras send tones
# of their own. The same reel is exported with the sound of its angles, with one camera's for all clips, with one clip
# silenced and with none; the tones are measured in the movies clip by clip, and the pictures must not change. Then 100
# events become one reel, which is edited and exported.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/reel_sound.py || fail "reel_sound: see above"
pass "reel_sound"
