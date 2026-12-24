#!/bin/sh
# What real compilers put into a module when nobody asks for anything special:
# clang for C and C++ at -O2, every clang that Debian packages, and
# AssemblyScript. Prints the features each module declares and uses, and the
# modules in base64 for pkgs/wasm. Needs network for packages.
set -eu
: "${FM_WORK:?}"
here="$(cd "$(dirname "$0")" && pwd)/wasm"
export DEBIAN_FRONTEND=noninteractive
{ apt-get update -qq; apt-get install -y -qq clang lld wabt nodejs npm; for v in 20 21 22; do apt-get install -y -qq "clang-$v" "lld-$v" || true; done; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; exit 1; }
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
for cc in clang clang-20 clang-21 clang-22; do
    command -v "$cc" >/dev/null || { echo "no $cc here"; continue; }
    "$cc" --version | head -1
    for name in title.c board.cpp; do
        out="$FM_WORK/$cc-$name.wasm"
        std="-std=c11"; case "$name" in *.cpp) std="-std=c++17 -fno-exceptions -fno-rtti" ;; esac
        # shellcheck disable=SC2086
        "$cc" --target=wasm32 -O2 $std -nostdlib -ffreestanding -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast \
            -Wl,--no-entry -Wl,-z,stack-size=8192 -Wl,--strip-debug -o "$out" "$here/$name" && emit "$cc $name" "$out"
    done
done
mkdir -p "$FM_WORK/as" && cd "$FM_WORK/as"
npm install --silent --no-audit --no-fund assemblyscript >npm.log 2>&1 || { tail -5 npm.log; exit 1; }
npx asc --version
npx asc "$here/counter.ts" -O2 --runtime stub --use abort= --outFile counter.wasm && emit "AssemblyScript counter.ts" counter.wasm
for m in "$FM_WORK"/clang*board.cpp.wasm counter.wasm; do echo "module $(basename "$m")"; base64 -w 500 "$m"; echo end; done
