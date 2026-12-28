#!/bin/sh
# Twenty tablets with /clocks of the real freemixd share the builds of the page: what they cost the show thread beside one
# tablet and none, in processor time, and the late frames meanwhile. Needs freemixd, freemix-cli
# and freemix-web-probe in $FM_BIN.
#   web_clocks_cost.sh [PAGE]
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
need_binary freemix-web-probe
timeout 200 python3 -B tools/e2e/web_clocks_cost.py "$@" || fail "web_clocks_cost"
pass "web_clocks_cost"
