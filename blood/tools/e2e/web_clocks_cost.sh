#!/bin/sh
# Twenty tablets with /clocks of the real freemixd share the builds of the page: what they cost the show thread in
# processor time beside none and beside twenty whose pages are each built, and the late frames meanwhile. Needs freemixd, freemix-cli
# and freemix-web-probe in $FM_BIN.
#   web_clocks_cost.sh [PAGE]
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
need_binary freemix-web-probe
code=0
timeout --foreground 300 python3 -B tools/e2e/web_clocks_cost.py "$@" || code=$?
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "web_clocks_cost"
pass "web_clocks_cost"
