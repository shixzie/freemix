#!/bin/sh
# The real daemon between OMT's own sender and receiver (libomtnet), both ways:
# picture, sound, tally, recording, discovery, restarts and 10 bits.
#   OMT_ROUNDS (3) times over; OMT_CASES picks some of omt_daemon.py's cases.
# Needs root, freemixd and freemix-cli in $FM_BIN, ffmpeg, and what omt_lib.sh needs.
. tools/e2e/omt_lib.sh
if [ "${1:-}" != inside ]; then
    for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || omt_fail "$name is not built"; done
    omt_tools
    omt_build
    exec unshare -n -m -u sh "$0" inside
fi
hostname omt-host
omt_inside
python3 -P tools/e2e/omt_daemon.py ${OMT_CASES:-}
