#!/bin/sh
# Agents against a show with real media: three FFmpeg cameras over RTSP, ISO files, replay, a data feed and a Program
# recording. First the ten questions of agent-evaluation.md, then five jobs that change the show. What the agent says is
# not believed: the daemon's state and the recorded files decide.
# A second reader follows the cameras at the media server. If a check of pictures or sound fails after a camera had come
# late there, the script ends with "NO VERDICT" and exit 75. FM_SHOW_PAUSE=1 makes the cameras late, to see that.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
code=0; python3 -B -u tools/e2e/agent_show.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "agent_show: see above"
pass "agent_show"
