#!/bin/sh
# WebAssembly scripts through the real daemon and the real CLI, on a project on
# disk. The modules are compiled from tools/e2e/wasm/*.c here. Three runs in a
# row, each on a new project; FM_WASM_RUNS changes that. Needs freemixd and
# freemix-cli built in this slot, and clang (installed if it is missing).
. tools/e2e/lib.sh
if ! command -v clang >/dev/null || ! command -v wasm-ld >/dev/null; then
    [ "$(id -u)" = 0 ] || fail "clang and lld are needed"
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq clang lld; } >"$FM_WORK/apt.log" 2>&1 ||
        { tail -5 "$FM_WORK/apt.log"; fail "clang could not be installed"; }
fi
need python3 clang wasm-ld
need_binary freemixd
need_binary freemix-cli
clang --version | head -1
modules="$FM_WORK/modules"
mkdir -p "$modules"
for name in cutter title spin bomb laps; do
    clang --target=wasm32 -O2 -std=c11 -nostdlib -ffreestanding -DTITLE=5 -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast \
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
