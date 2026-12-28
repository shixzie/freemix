#!/bin/sh
# Counting by shortcut while a data feed runs, in the real daemon (GX-003). One watched CSV file fills three fields of
# a score bug on air; the fourth has no feed. 200 presses on the free score count 200 while the file keeps changing,
# each once, also when a press is sent twice. A press on a fed score holds the feed: new rows do not overwrite it,
# also not after a restart, until somebody with the right resumes it. The counts and the feed also survive a SIGKILL.
# All of it over freemix-cli.
# FM_PRESSES (200). Needs freemixd and freemix-cli in $FM_BIN. No root, no media files and no network.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
export XDG_STATE_HOME="$FM_WORK/state" PYTHONPATH=tools/e2e
python3 -B tools/e2e/scoreboard_daemon.py || { tail -n 8 "$FM_WORK/board.err" >&2; fail "scoreboard_daemon"; }
pass "scoreboard_daemon"
