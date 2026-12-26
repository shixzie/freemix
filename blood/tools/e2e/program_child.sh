#!/bin/sh
# Code Mode runs each program in a process of its own: what that process may do, and what becomes of the answer when it is
# killed, hangs or uses too much. Needs the built freemix-cli and python3, on Linux. No daemon.
. tools/e2e/lib.sh
need python3
need_binary freemix-cli
python3 -B tools/e2e/program_child.py "$FM_BIN/freemix-cli" || fail "program_child: see above"
pass "program_child"
