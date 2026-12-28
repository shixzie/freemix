#!/bin/sh
# One Code Mode program runs a rundown of ten cues: a loop, reads side by side, a refusal that it recovers from, a wait
# for a sound level, and a stop when the operator takes over. Then the same program while its MCP server is killed with
# SIGKILL and its control connection is cut right after a change was sent. The recorded Program, the show's revision and
# the journal decide whether a change was lost or made twice. A change whose receipt may be gone is told as unknown and is
# not sent as a new one. Then programs that break a limit, lack a grant or look for a way out.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/agent_rundown.py || fail "agent_rundown: see above"
pass "agent_rundown"
