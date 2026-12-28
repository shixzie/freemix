#!/bin/sh
# A replay on Program shows every picture as often as its speed says (OR-013): each once at 100 %, each twice at 50 %,
# every second one at 200 %. A camera sends the wall clock's frame number in the picture; the real daemon captures it,
# plays it from a deck on Program and records Program. The recording is compared with the camera's own file.
# During each play another event is saved, and every stored segment must have its end mark within 2 s of its end: the
# worker that plays waits for no disk, a writer beside it does.
# SPEED_CASES picks from: plain, with all cameras in the folder of the replay; folders, with a --replay-camera-dir for each,
# whose reads have a limit in time that a healthy disk must never feel; two, with two decks on one such folder at once,
# where each read takes 4 ms longer, which makes more than 400 ms in a second. SPEED_TWO=1920x1080@60 plays that case at
# this size and rate without longer reads, on a machine that can draw and record such a show.
# The show and the replay worker tick by clocks that begin at different moments, so the daemon is started many times.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and network access for mediamtx.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl cc
need_binary freemixd
need_binary freemix-cli
# A development build is several times slower: it shows pictures late or not at all, which says nothing about the product.
# Only the optimised link packs its relocations. REPLAY_SPEED_ANY_BUILD=1 runs it all the same.
if [ -z "${REPLAY_SPEED_ANY_BUILD:-}" ] && ! grep -aq '\.relr\.dyn' "$FM_BIN/freemixd"; then
    fail "replay_speed needs an optimised build: this freemixd is a development build, so nothing was judged (use a rel-, rel2-, perf- or b5- slot)"
fi
. tools/e2e/url_server.sh
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
python3 -B -u tools/e2e/replay_speed.py ${SPEED_CASES:-plain folders two} || fail "replay_speed: see above"
pass "replay_speed"
