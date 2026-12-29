#!/bin/sh
# What one page of /guests and one of /clocks cost the show thread of the real freemixd in processor time, beside rounds
# in which nobody asks: eight guests and 64 inputs; one clock and one title, then 64 and 40. Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN,
# optimised, and a quiet machine; ends with 75 when the figure moves too much to be judged.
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
