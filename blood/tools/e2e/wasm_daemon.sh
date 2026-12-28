#!/bin/sh
# WebAssembly scripts through the real daemon and the real CLI, on a project on
# disk. The modules are compiled from tools/e2e/wasm/*.c here. One run on a
# new project; FM_WASM_RUNS=N makes N of them. Needs freemixd and
# freemix-cli built in this slot, of any build; installs the clang named in
# wasm_tools.sh. Nothing here depends on speed: wasm_load.sh times the frames.
. tools/e2e/lib.sh
. tools/e2e/wasm_tools.sh
wasm_packages python3 procps
need_binary freemixd
need_binary freemix-cli
wasm_clang 19 "$CLANG_19"
wasm_modules cutter title spin bomb laps
runs="${FM_WASM_RUNS:-1}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    FM_WORK="$FM_WORK/run-$n" FM_MODULES="$modules" timeout 240 python3 -B tools/e2e/wasm_daemon.py || {
        # The time limit ends Python before it can stop its daemon.
        pkill -KILL -f "freemixd serve $FM_WORK" || true
        fail "wasm daemon run $n of $runs"
    }
    pass "wasm daemon run $n of $runs"
    n=$((n + 1))
done
