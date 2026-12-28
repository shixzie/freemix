#!/bin/sh
# What LiveLAN costs (OR-017): the daemon's figures for each viewer and for all of them against the bytes that real HTTP
# clients of different speeds received, the calculated cost of a full house, viewers turned away, and that no status, log
# or agent answer names a viewer's address or cookie. Needs freemixd and freemix-cli in $FM_BIN.
# live_lan.sh seats: who keeps a place in a full house of 32: a slow viewer that gets whole segments does, one that only
# trickles gives it up after 30 s, and what each is told. FM_SECONDS (40): how long the figures are compared.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
python3 -B tools/e2e/live_lan.py "${1:-rates}"
