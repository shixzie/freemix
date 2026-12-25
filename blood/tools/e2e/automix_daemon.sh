#!/bin/sh
# Microphone gain sharing on the show's own sound (AU-007) in the real daemon: four people talk in turn, over each other
# and not at all, while a recording and an HLS stream run. Each microphone carries a faint tone above the speech, so the
# recording itself tells the gain of every strip at any time. The same show without an attack is the control.
# FM_RUNS (3) times. Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
for n in 1 2 3 4; do [ -s "tools/e2e/speech/talker$n.opus" ] || fail "tools/e2e/speech/talker$n.opus is missing"; done
python3 -B tools/e2e/automix_daemon.py
