#!/bin/sh
# Compiles the C scripts in tools/e2e/wasm with the clang named in wasm_tools.sh and compares
# each module with the one beside its source and with the one that the "wasm scripts:" tests of pkgs/control run.
# every.c and state.c cover the imports of freemix_v1.h. The first has an exact
# binary fixture, the second an import fixture and a live run in wasm_daemon.sh.
# It fails if a module differs or a reference is missing. After a change of a source it prints the new module.
set -eu
: "${FM_WORK:?names the folder to work in}"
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

# Keep the new reads independently typed in the script tests. An omitted
# declaration, mismatched signature or incorrect import name must fail here.
python3 - "$here" <<'PY'
import pathlib, re, sys
header = (pathlib.Path(sys.argv[1]) / "freemix_v1.h").read_text()
example = (pathlib.Path(sys.argv[1]) / "state.c").read_text()
source = pathlib.Path("pkgs/script/wasm_header_tests.blood").read_text()
wat = re.search(r'WASM_STATE_IMPORTS: str = r#"(.*?)"#', source, re.S).group(1)
declared = re.findall(r'^FM_IMPORT\((\w+)\) (\w+) fm_\1\((\w+)(?: \w+)?\);$', header, re.M)
table = {name: (result, arg) for name, result, arg in declared
         if name not in {"program_input", "preview_input", "log", "wait"}}
needed = {name: ("int" if result == "i32" else "fm_input_id", "fm_i64" if arg else "void")
          for name, arg, result in re.findall(r'\(import "freemix_v1" "(\w+)" \(func (\(param i64\) )?\(result (i32|i64)\)\)\)', wat)}
if not needed or table != needed or any("fm_" + name + "(" not in example for name in needed):
    sys.exit("state.c, header and module disagree: %s / %s" % (table, needed))
print("PASS state: %s additional host functions" % len(needed))
PY
clang-19 --target=wasm32 -std=c11 -Wall -Werror -nostdlib -ffreestanding -fsyntax-only "$here/state.c" || wasm_fail "clang accepts state.c"
