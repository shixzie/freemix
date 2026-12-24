#!/bin/sh
# Control sessions over WebSocket (/v1/control) with the real freemixd: who gets in, who is refused and
# how, commands and their answers, a full house, clients that vanish, and the goodbye when it stops.
. tools/e2e/lib.sh
need python3
need_binary freemixd
python3 -I tools/e2e/ws_control.py "$FM_BIN/freemixd" "$FM_WORK" "${WS_RUNS:-3}" || fail "control over WebSocket"
pass "control over WebSocket"
