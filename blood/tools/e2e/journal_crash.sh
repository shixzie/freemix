#!/bin/sh
# Kills the authority at random times on a real disk and checks that nothing acknowledged is lost.
# Needs the built freemix-journal-probe, python3.
. tools/e2e/lib.sh
need python3
need_binary freemix-journal-probe
started=$(date +%s)
bad=0
for mode in crash; do
    python3 tools/e2e/journal_judge.py "$mode" "$FM_BIN/freemix-journal-probe" "$FM_WORK" || bad=1
done
echo "seconds=$(($(date +%s) - started))"
[ "$bad" = 0 ] || fail "journal_crash: see the anomalies above"
pass "journal_crash"
