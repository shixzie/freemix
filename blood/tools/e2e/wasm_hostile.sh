#!/bin/sh
# Modules made to be slow or deadly, on the real daemon: the slowest to check, the slowest to run, and one that
# kills its checker. The show's frames go on through all of them.
# Needs freemixd and freemix-cli built in this slot.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
FM_MODULES="$PWD/tools/e2e/wasm" timeout 280 python3 -B tools/e2e/wasm_hostile.py || fail "wasm_hostile: see above"
pass "wasm_hostile"
