#!/bin/sh
# Kills the real daemon again and again while real clients edit its project, starts it again and checks that every
# acknowledged edit is there, that a retry gets its first answer and that there is never a second writer.
# FM_CRASH_MODE=errors kills at exact system calls and breaks the disk instead; that needs strace and root.
# FM_CRASH_KILLS changes the number of kills. Needs the built freemixd and freemix-cli, python3.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
mode="${FM_CRASH_MODE:-crash}"
if [ "$mode" = errors ] && ! command -v strace >/dev/null 2>&1; then
    { apt-get update && apt-get install -y strace; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install strace"
fi
started=$(date +%s)
bad=0
python3 -B tools/e2e/daemon_judge.py "$mode" "$FM_BIN" "$FM_WORK" "${FM_CRASH_KILLS:-300}" || bad=1
echo "seconds=$(($(date +%s) - started))"
[ "$bad" = 0 ] || fail "daemon_crash $mode: see the anomalies above"
pass "daemon_crash $mode"
