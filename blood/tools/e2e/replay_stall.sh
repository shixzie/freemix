#!/bin/sh
# Exports start, are cancelled and finish while a deck plays on Program, on a replay disk that holds for 2 s in every 5 s
# (OR-013, OR-016): Program must show every picture once, an export is not told as finished before its file is on the
# disk, and a cancel is told within a second. See replay_stall.py.   STALL_CASES="healthy sync"
# With "+folders" the cameras have folders of their own on that disk: no read of the deck may be refused, and a flush that
# takes 2 s is no disk that hangs.
# STALL_SHOW=640x360@30 runs it at this size and rate, for a disk that does not take the 222 MB/s of two raw cameras of
# 1280x720 at 30; STALL_READ_US=4000 makes each read so much longer. Every check and the last line say what was used.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3, cc and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl cc
need_binary freemixd
need_binary freemix-cli
grep -aq '\.relr\.dyn' "$FM_BIN/freemixd" || fail "replay_stall needs an optimised build: this freemixd is a development build, so nothing was judged"
. tools/e2e/url_server.sh
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
python3 -B -u tools/e2e/replay_stall.py ${STALL_CASES:-healthy sync all all-idle healthy+folders sync+folders} || fail "replay_stall: see above"
pass "replay_stall $(cat "$FM_WORK/form")"
