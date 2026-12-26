#!/bin/sh
# Whether pictures are in time, and what to take out: the same figures from the command line, the control room's page and
# a program of an agent, for a light show and for one that is blurred too often. It judges no speed.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
python3 -I tools/e2e/picture_figures.py "$FM_BIN" "$FM_WORK" || fail "the figures about pictures"
pass "the figures about pictures"
