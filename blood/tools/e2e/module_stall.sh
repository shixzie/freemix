#!/bin/sh
# The files of scripts' modules on a disk that stands still for 3 s, and on one that fails, with a real daemon: see module_stall.py.
# The recording must have every picture once, and the show's own thread must neither read nor write such a file.
# FM_MODULE_STALL_WRONG=1 leaves the disk healthy, and the script must fail.
. tools/e2e/lib.sh
need python3 cc ffmpeg
[ "$(uname -s)" = Linux ] || lacks "Linux"
need_binary freemixd
need_binary freemix-cli
for name in cutter laps; do [ -s "tools/e2e/wasm/$name.wasm" ] || fail "tools/e2e/wasm/$name.wasm is missing"; done
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
FM_SHIM="$FM_WORK/slow_disk.so" FM_MODULES="$PWD/tools/e2e/wasm" timeout --foreground 420 python3 -B tools/e2e/module_stall.py || fail "module_stall: see above"
pass "module_stall"
