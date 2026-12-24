#!/bin/sh
# Compiles the C scripts in tools/e2e/wasm with clang and prints each module
# in base64. With a module of the same name beside its source, it also says
# whether that one is still what the source gives. The tests named
# "wasm scripts:" in pkgs/control run the checked-in modules on a real
# authority. Needs clang with the wasm32 target and wasm-ld.
set -eu
here="$(cd "$(dirname "$0")" && pwd)/wasm"
work="${FM_WORK:-$(mktemp -d)}"
if ! command -v clang >/dev/null || ! command -v wasm-ld >/dev/null; then
  # A fresh sandbox has neither.
  if [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null; then
    apt-get update -qq >/dev/null 2>&1 && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq clang lld >/dev/null 2>&1 || true
  fi
fi
command -v clang >/dev/null && command -v wasm-ld >/dev/null || { echo "clang and lld are needed"; exit 1; }
clang --version | head -1
bad=0
for name in cutter title spin bomb; do
  clang --target=wasm32 -mcpu=mvp -Oz -std=c11 -Wall -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast -nostdlib -ffreestanding \
    -Wl,--no-entry -Wl,--strip-all -Wl,-z,stack-size=8192 -o "$work/$name.wasm" "$here/$name.c"
  if [ -f "$here/$name.wasm" ]; then
    if cmp -s "$work/$name.wasm" "$here/$name.wasm"; then echo "same $name"; else echo "DIFFERENT $name"; bad=1; fi
  fi
  echo "module $name $(wc -c < "$work/$name.wasm" | tr -d ' ')"
  base64 -w 100 "$work/$name.wasm"
  echo end
done
exit $bad
