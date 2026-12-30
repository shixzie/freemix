#!/bin/sh
# Modules made to be slow or deadly, on the real daemon: the slowest to check, the slowest to run, and one that
# kills its checker. The show's frames go on through all of them.
# Its frames are judged by frame_judge.py, so it wants an optimised daemon and the machine to itself; else it ends with NO VERDICT and 75.
# Needs freemixd and freemix-cli built in this slot.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
code=0
FM_MODULES="$PWD/tools/e2e/wasm" timeout --foreground 280 python3 -B tools/e2e/wasm_hostile.py || code=$?
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "wasm_hostile: see above"
pass "wasm_hostile"
