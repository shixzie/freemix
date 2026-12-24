#!/bin/sh
# The real daemon with OMT's own peers at high rates, with fields, over slow
# links and through reconnect storms. OMT_CASES picks some of omt_rates.py's
# cases; `soak` runs only when named, OMT_SOAK (600) seconds long.
# Needs what omt_daemon.sh needs.
. tools/e2e/omt_lib.sh
if [ "${1:-}" != inside ]; then
    for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || omt_fail "$name is not built"; done
    omt_tools
    omt_build
    exec unshare -n -m -u sh "$0" inside
fi
hostname omt-host
omt_inside
python3 -P tools/e2e/omt_rates.py ${OMT_CASES:-}
