#!/bin/sh
# Compiles the C scripts in tools/e2e/wasm with the clang named in wasm_tools.sh, which it installs, and compares
# each module with the one beside its source and with the one that the "wasm scripts:" tests of pkgs/control run.
# every.c calls each function of freemix_v1.h; the test of pkgs/script that holds it finds what the header lacks.
# It fails if a module differs or a reference is missing. After a change of a source it prints the new module.
set -eu
: "${FM_WORK:=$(mktemp -d)}"
. tools/e2e/wasm_tools.sh
here=tools/e2e/wasm
wasm_packages python3
wasm_clang 19 "$CLANG_19"
for name in cutter title spin bomb laps every; do
    made="$FM_WORK/$name.wasm"
    clang-19 --target=wasm32 -mcpu=mvp -Oz -std=c11 -Wall -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast -nostdlib -ffreestanding \
        -Wl,--no-entry -Wl,--strip-all -Wl,-z,stack-size=8192 -o "$made" "$here/$name.c" || wasm_fail "clang compiles $name.c"
    wasm_same "$name" "$made" "$here/$name.wasm" "$here/$name.wasm"
    # Only the daemon runs laps.
    [ "$name" != laps ] || continue
    tests=pkgs/control/script_wasm_data_tests.blood
    [ "$name" != every ] || tests=pkgs/script/wasm_header_tests.blood
    constant="WASM_$(echo "$name" | tr '[:lower:]' '[:upper:]')"
    wasm_constant "$tests" "$constant" "$FM_WORK/$name.test" || wasm_fail "$tests has no $constant"
    wasm_same "$name" "$made" "$FM_WORK/$name.test" "$constant"
done
