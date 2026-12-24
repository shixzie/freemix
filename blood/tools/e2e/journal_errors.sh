#!/bin/sh
# Fills the disk, breaks system calls and kills at exact ones, then checks the same contract.
# Needs the built freemix-journal-probe, python3, strace and root.
. tools/e2e/lib.sh
need python3
need_binary freemix-journal-probe
command -v strace >/dev/null 2>&1 || { apt-get update && apt-get install -y strace; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install strace"
started=$(date +%s)
bad=0
for mode in errors; do
    python3 tools/e2e/journal_judge.py "$mode" "$FM_BIN/freemix-journal-probe" "$FM_WORK" || bad=1
done
echo "seconds=$(($(date +%s) - started))"
[ "$bad" = 0 ] || fail "journal_errors: see the anomalies above"
pass "journal_errors"
