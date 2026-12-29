#!/bin/sh
# Counting by shortcut while a data feed runs, in the real daemon (GX-003; text and number fields of GX-005). One
# watched CSV file fills three fields of a score bug on air; the fourth has no feed. The file changes ten times, and
# after each change the presses on the free score go on until the new row is on the title, at least twenty of them:
# every press counts once, also when it is sent twice. A press on a fed score holds the feed: new rows do not
# overwrite it, also not after a restart, until somebody with the right resumes it. The counts and the feed also
# survive a SIGKILL. All of it over freemix-cli.
# FM_PRESSES (200) is the least number of presses. Needs freemixd and freemix-cli in $FM_BIN. No root, no media files
# and no network.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
export XDG_STATE_HOME="$FM_WORK/state" PYTHONPATH=tools/e2e
python3 -B tools/e2e/scoreboard_daemon.py || { tail -n 8 "$FM_WORK/board.err" >&2; fail "scoreboard_daemon"; }
pass "scoreboard_daemon"
