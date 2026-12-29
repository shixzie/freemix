#!/bin/sh
# Makes the fixtures of pkgs/wasm from the official WebAssembly test suite again and fails if they are not the
# ones in pkgs/wasm/spec_data_tests.blood. tools/ci/peers.sh fetches the suite. FM_WASM_SPEC_PRINT=1 prints them packed instead, to
# replace that file:
#   python3 tools/e2e/wasm_spec.py --unpack <OUTPUT >pkgs/wasm/spec_data_tests.blood
set -eu
: "${FM_WORK:?}"
. tools/e2e/wasm_tools.sh
wasm_packages python3 wabt
want_peer wasm-spec complete
wast2json --version
kept=pkgs/wasm/spec_data_tests.blood
[ -s "$kept" ] || { echo "FAIL $kept is missing"; exit 1; }
python3 -B tools/e2e/wasm_spec.py "$FM_WORK" "$FM_PEERS/wasm-spec" >"$FM_WORK/packed"
[ -z "${FM_WASM_SPEC_PRINT:-}" ] || { cat "$FM_WORK/packed"; exit 0; }
python3 -B tools/e2e/wasm_spec.py --unpack <"$FM_WORK/packed" >"$FM_WORK/made"
cmp "$FM_WORK/made" "$kept" || { echo "FAIL the test suite gives other fixtures than $kept"; exit 1; }
echo "PASS $(wc -c <"$kept" | tr -d ' ') bytes of fixtures, as in $kept"
