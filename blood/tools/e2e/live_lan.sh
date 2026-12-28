#!/bin/sh
# What LiveLAN costs (OR-017): the daemon's figures for each viewer and for all of them against the bytes that real HTTP
# clients of different speeds received, the calculated cost of a full house, viewers turned away, and that no status, log
# or agent answer names a viewer's address or cookie. Needs freemixd and freemix-cli in $FM_BIN.
# FM_SECONDS (40): how long the figures are compared.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
python3 -B tools/e2e/live_lan.py
