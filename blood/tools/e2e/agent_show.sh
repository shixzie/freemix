#!/bin/sh
# Agents against a show with real media: three FFmpeg cameras over RTSP, ISO files, replay, a data feed and a Program
# recording. First the ten questions of agent-evaluation.md, then five jobs that change the show. What the agent says is
# not believed: the daemon's state and the recorded files decide.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/agent_show.py || fail "agent_show: see above"
pass "agent_show"
