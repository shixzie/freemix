#!/bin/sh
# What LiveLAN costs (OR-017): the daemon's figures for each viewer and for all of them against the bytes that real HTTP
# clients of different speeds received, the calculated cost of a full house, viewers turned away, and that no status, log
# or agent answer names a viewer's address or cookie. Needs freemixd and freemix-cli in $FM_BIN.
# live_lan.sh seats: who keeps a place in a full house of 32: a slow viewer that gets whole segments does, one that only
# trickles gives it up after 30 s, and what each is told. FM_SECONDS (40): how long the figures are compared.
# live_lan.sh page: the viewer page in a real Chromium: a wrong PIN and what it says, the picture and how long a cut takes to
# reach it, then many addresses that guess the PIN and hold connections while the picture goes on, and a new PIN. Needs chromium.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
if [ "${1:-}" = page ]; then
    need chromium
    python3 -B tools/e2e/chromium_start.py --place || exit 77
fi
make_tokens
export OPERATOR VIEWER ADMIN
python3 -B tools/e2e/live_lan.py "${1:-rates}"
