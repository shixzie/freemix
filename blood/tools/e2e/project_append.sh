#!/bin/sh
# The headless Studio launcher uses real project locks and a separate checker.
# Reopen the result with the CLI, which has an independent path to recovery.
. tools/e2e/lib.sh
need python3
need_binary freemix-cli
need_binary freemix-rejoin-probe
python3 -B -u tools/e2e/project_append.py || fail "project_append: see above"
pass "project_append"
