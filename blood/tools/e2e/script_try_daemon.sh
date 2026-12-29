#!/bin/sh
# A dry run of a script (script try) on the real daemon with native media: while it runs, no revision, no byte
# of the journal or project and no Program pixel changes; the same script then does for real what was listed.
# Needs freemixd and freemix-cli built in this slot. The modules are those in tools/e2e/wasm.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
for name in cutter spin title; do [ -s "tools/e2e/wasm/$name.wasm" ] || fail "tools/e2e/wasm/$name.wasm is missing"; done
FM_MODULES="$PWD/tools/e2e/wasm" timeout --foreground 240 python3 -B tools/e2e/script_try_daemon.py || fail "script_try_daemon: see above"
pass "script_try_daemon"
