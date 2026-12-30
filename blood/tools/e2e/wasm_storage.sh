#!/bin/sh
# Where the modules of scripts are kept, on the real daemon over restarts: a running script and a new module, a
# project copied to another station, a lost and a damaged file, and modules that no script names any more.
# Needs freemixd and freemix-cli built in this slot. The modules are those in tools/e2e/wasm.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
for name in cutter spin title bomb laps; do [ -s "tools/e2e/wasm/$name.wasm" ] || fail "tools/e2e/wasm/$name.wasm is missing"; done
FM_MODULES="$PWD/tools/e2e/wasm" timeout --foreground 240 python3 -B tools/e2e/wasm_storage.py || fail "wasm_storage: see above"
pass "wasm_storage"
