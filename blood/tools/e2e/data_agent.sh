#!/bin/sh
# An agent brings data to a title in the real freemixd, over MCP and in Code Mode: it finds the methods, reads what
# is granted, tests a source, adds and maps it, holds and resumes, reads the last fault, and takes all back.
# usage: data_agent.sh [RUNS]     Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
runs="${1:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    FM_WORK="$FM_WORK/run-$n" timeout --foreground 200 python3 -B tools/e2e/data_agent.py || fail "data agent run $n"
    pass "data agent run $n of $runs"
    n=$((n + 1))
done
pass "data_agent"
