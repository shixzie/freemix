#!/bin/sh
# Whether a display with projection correction goes on while a page waits for a project disk that stands still.
# See projection_slow.py. The windows are the diagnostic ones, so no display is needed.
# When no press had to wait, or the machine is too slow without any stall, it ends with "NO VERDICT" and exit 75, which is
# no pass. FM_PROJ_NOSTALL=1 leaves the disk alone, to see that. SLOW_BIN=another freemixd
. tools/e2e/lib.sh
need python3 cc
need_binary freemixd
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
code=0
python3 tools/e2e/projection_slow.py "${SLOW_BIN:-$FM_BIN/freemixd}" "$FM_WORK/slow_disk.so" "$FM_WORK" || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" -eq 0 ] || fail "the projected picture stands still while a page waits for the disk"
pass "the projected picture goes on while a page waits for the disk"
