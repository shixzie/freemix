#!/bin/sh
# VJ-005 and VJ-009. Route a real deck to Program. Verify its recorded pixels and reopen.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/clip_grid.py || fail "clip_grid: see above"
# SW-003: Stingers and pads that want the same memory, also after a restart.
python3 -B -u tools/e2e/clip_room.py || fail "clip_room: see above"
pass "clip_grid"
