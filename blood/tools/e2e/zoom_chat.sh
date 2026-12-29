#!/bin/sh
# Zoom meeting chat in the real freemixd: a chat file that grows, is rewritten and gives way to the next meeting,
# and signed webhook requests, each on a title through a data feed and through the moderators' desk.
# The chat texts and requests are WRITTEN here after published layouts. No Zoom account and no meeting is involved.
# usage: zoom_chat.sh [RUNS]     Needs freemixd, freemix-cli and freemix-web-probe (for pairing) in $FM_BIN.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
need_binary freemix-web-probe
runs="${1:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    FM_WORK="$FM_WORK/run-$n" timeout --foreground 200 python3 -B tools/e2e/zoom_chat.py || fail "zoom chat run $n"
    pass "zoom chat run $n of $runs"
    n=$((n + 1))
done
pass "zoom_chat"
