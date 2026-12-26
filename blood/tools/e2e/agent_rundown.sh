#!/bin/sh
# One Code Mode program runs a rundown of ten cues: a loop, reads side by side, a refusal that it recovers from, a wait
# for a sound level, and a stop when the operator takes over. Then the same program while its control connection is cut
# right after a change was sent, and programs that break a limit, lack a grant or look for a way out. The recorded
# Program, the show's revision and the journal decide whether a change was lost, made twice or made at all.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/agent_rundown.py || fail "agent_rundown: see above"
pass "agent_rundown"
