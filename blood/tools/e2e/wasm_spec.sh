#!/bin/sh
# Turns the official WebAssembly test suite into the fixtures of pkgs/wasm. Needs network. It prints them
# packed and changes nothing in the tree. To make pkgs/wasm/spec_data_tests.blood from what it prints:
#   python3 tools/e2e/wasm_spec.py --unpack <OUTPUT >pkgs/wasm/spec_data_tests.blood
set -eu
: "${FM_WORK:?}"
command -v wast2json >/dev/null 2>&1 || { apt-get update && apt-get install -y wabt; } >"$FM_WORK/apt.log" 2>&1 || { echo "FAIL cannot install wabt"; exit 1; }
wast2json --version
python3 -B tools/e2e/wasm_spec.py "$FM_WORK"
