#!/bin/sh
# Input that makes its reader trap must never end the daemon: a child of its own executable reads it first.
# The trap is made on demand (FREEMIX_VET_SELFTEST, which only that child looks at). Needs the built freemixd
# and freemix-cli, python3.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/vet_judge.py "$FM_BIN" "$FM_WORK" || fail "vet_daemon: see above"
pass "vet_daemon"
