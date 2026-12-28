#!/bin/sh
# Page turns of a slideshow by a script, a WebAssembly module, a cue and a shortcut on the real daemon (RC-010, RC-017),
# each judged by the page that `page INPUT show` names afterwards. A dry run turns nothing, and neither does a restart.
# Needs freemixd and freemix-cli built in this slot. Nothing here depends on speed.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
[ -s tools/e2e/wasm/cutter.wasm ] || fail "tools/e2e/wasm/cutter.wasm is missing"
FM_MODULES="$PWD/tools/e2e/wasm" timeout 240 python3 -B tools/e2e/script_pages_daemon.py || {
    # The time limit ends Python before it can stop its daemon.
    pkill -KILL -f "freemixd serve $FM_WORK" || true
    fail "script_pages_daemon: see above"
}
pass "script_pages_daemon"
