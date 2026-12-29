#!/bin/sh
# What a page of /guests and one of /clocks, twenty browsers with them and one copy of what they show cost the show thread of
# the real freemixd: eight guests and 64 inputs; one clock and one title, then 64 and 256 clocks with 40 titles. Needs
# freemixd, freemix-cli and freemix-web-probe in $FM_BIN, optimised, and a quiet machine. Ends with 75 when a figure moves too
# much to be judged, or when what one copy costs is over the limit or was never seen.
#   web_clocks_cost.sh [PAGE]...
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
need_binary freemix-web-probe
code=0
timeout 800 python3 -B tools/e2e/web_clocks_cost.py "$@" || code=$?
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "web_clocks_cost"
pass "web_clocks_cost"
