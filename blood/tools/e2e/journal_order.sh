#!/bin/sh
# Checks the order of writes, syncs and renames, and that two writers never share a name.
# Needs the built freemix-journal-probe, python3 and strace.
. tools/e2e/lib.sh
need python3
need_binary freemix-journal-probe
command -v strace >/dev/null 2>&1 || { apt-get update && apt-get install -y strace; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install strace"
started=$(date +%s)
bad=0
for mode in order race; do
    python3 tools/e2e/journal_judge.py "$mode" "$FM_BIN/freemix-journal-probe" "$FM_WORK" || bad=1
done
echo "seconds=$(($(date +%s) - started))"
[ "$bad" = 0 ] || fail "journal_order: see the anomalies above"
pass "journal_order"
