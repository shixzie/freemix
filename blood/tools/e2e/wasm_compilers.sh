#!/bin/sh
# What real compilers put into a module when nobody asks for anything special: clang 19 and 22 for C and C++ at
# -O2, and AssemblyScript, each in the version named in wasm_tools.sh, which this installs. Prints the features each
# module declares and uses, and fails unless board.cpp and counter.ts give the modules that
# pkgs/script/wasm_compiled_tests.blood runs. Needs network for packages.
set -eu
: "${FM_WORK:?}"
. tools/e2e/wasm_tools.sh
here="$PWD/tools/e2e/wasm"
tests="$PWD/pkgs/script/wasm_compiled_tests.blood"
wasm_packages ca-certificates python3 wabt nodejs npm
wasm_clang 19 "$CLANG_19"
wasm_clang 22 "$CLANG_22"
emit() { # NAME MODULE
    echo "== $1: $(wc -c <"$2" | tr -d ' ') bytes"
    python3 - "$2" <<'PY'
import sys
b = open(sys.argv[1], "rb").read()
def leb(at):
    out = shift = 0
    while True:
        out |= (b[at] & 127) << shift; shift += 7; at += 1
        if b[at - 1] < 128: return out, at
at, ids = 8, []
while at < len(b):
    kind = b[at]; size, at = leb(at + 1); ids.append(kind)
    if kind == 0:
        n, p = leb(at); name = b[p:p + n].decode()
        if name == "target_features":
            n, p = leb(p + n); said = []
            for _ in range(n):
                k, q = leb(p + 1); said.append(chr(b[p]) + b[q:q + k].decode()); p = q + k
            print("declares", *said)
    at += size
print("sections", *ids)
PY
    wasm-objdump -d "$2" | grep -oE '(memory|table|data|elem)\.[a-z]+|i(32|64)\.extend(8|16|32)_s|trunc_sat[a-z_0-9]*|call_indirect.*|ref\.[a-z]+' | sort | uniq -c | sed 's/^/  /' || true
    wasm-objdump -x "$2" 2>/dev/null | grep -E '^ - segment\[[0-9]+\]|^ - (memory|table)\[|<- ' | head -12 || true
}
for major in 19 22; do
    for name in title.c board.cpp; do
        # The module holds the name of its file.
        case "$major" in 19) out="$FM_WORK/clang-$name.wasm" ;; *) out="$FM_WORK/clang-$major-$name.wasm" ;; esac
        std="-std=c11"; case "$name" in *.cpp) std="-std=c++17 -fno-exceptions -fno-rtti" ;; esac
        # shellcheck disable=SC2086
        "clang-$major" --target=wasm32 -O2 $std -nostdlib -ffreestanding -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast \
            -Wl,--no-entry -Wl,-z,stack-size=8192 -Wl,--strip-debug -o "$out" "$here/$name" || wasm_fail "clang $major compiles $name"
        emit "clang $major $name" "$out"
    done
    wasm_constant "$tests" "WM_BOARD_$major" "$FM_WORK/board-$major.test" || wasm_fail "no WM_BOARD_$major"
    wasm_same "board.cpp by clang $major" "$out" "$FM_WORK/board-$major.test" "WM_BOARD_$major"
done
mkdir -p "$FM_WORK/as" && cd "$FM_WORK/as"
npm install --silent --no-audit --no-fund "assemblyscript@$ASSEMBLYSCRIPT" >npm.log 2>&1 || { tail -n 5 npm.log >&2; wasm_fail "could not install AssemblyScript $ASSEMBLYSCRIPT"; }
npx asc --version
npx asc "$here/counter.ts" -O2 --runtime stub --use abort= --outFile counter.wasm || wasm_fail "AssemblyScript compiles counter.ts"
emit "AssemblyScript counter.ts" counter.wasm
wasm_constant "$tests" WM_COUNTER counter.test || wasm_fail "no WM_COUNTER"
wasm_same counter.ts counter.wasm counter.test WM_COUNTER
