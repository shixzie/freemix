#!/bin/sh
# WebAssembly scripts through the real daemon and the real CLI, on a project on
# disk. The modules are compiled from tools/e2e/wasm/*.c here. Three runs in a
# row, each on a new project; FM_WASM_RUNS changes that. Needs freemixd and
# freemix-cli built in this slot; installs the clang named in wasm_tools.sh.
. tools/e2e/lib.sh
. tools/e2e/wasm_tools.sh
wasm_packages python3 procps
need_binary freemixd
need_binary freemix-cli
wasm_clang 19 "$CLANG_19"
modules="$FM_WORK/modules"
mkdir -p "$modules"
for name in cutter title spin bomb laps; do
    clang-19 --target=wasm32 -O2 -std=c11 -nostdlib -ffreestanding -DTITLE=5 -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast \
        -Wl,--no-entry -Wl,--strip-all -Wl,-z,stack-size=8192 -o "$modules/$name.wasm" "tools/e2e/wasm/$name.c" || fail "clang compiles $name.c"
done
runs="${FM_WASM_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    FM_WORK="$FM_WORK/run-$n" FM_MODULES="$modules" timeout 240 python3 -B tools/e2e/wasm_daemon.py || fail "wasm daemon run $n of $runs"
    pass "wasm daemon run $n of $runs"
    n=$((n + 1))
done
