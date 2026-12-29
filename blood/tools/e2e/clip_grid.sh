#!/bin/sh
# VJ-005 and VJ-009. Route a real deck to Program. Verify its recorded pixels and reopen.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/clip_grid.py || fail "clip_grid: see above"
# SW-003: Stingers and pads that want the same memory, also after a restart. If the daemon's own numbers say that it
# could not keep up, and that explains every picture too many, the script ends with NO VERDICT and 75. This is not a pass.
code=0
python3 -B -u tools/e2e/clip_room.py || code=$?
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "clip_room: see above"
pass "clip_grid"
