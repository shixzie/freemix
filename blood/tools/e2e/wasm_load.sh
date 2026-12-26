#!/bin/sh
# What endless WebAssembly modules cost the show: eight of them at once on the real daemon, and the frames must not notice.
# The correctness of scripts is in wasm_daemon.sh. This one is judged by the clock, so it asks for an optimised freemixd and a
# machine with nothing else to do (FM_ALONE=1 where the job server knows it). Without either it judges nothing: it prints
# NO VERDICT with the reason and ends with 75.
# Late frames fail, with one allowance: those that the project's journal causes by waiting for the disk on the show thread (RC-012); the last
# line counts them. The allowance goes when the journal's writes leave the show thread, in that landing or the one after.
# Needs freemixd and freemix-cli built in this slot.
. tools/e2e/lib.sh
. tools/e2e/wasm_tools.sh
need_binary freemixd
need_binary freemix-cli
grep -aq '\.relr\.dyn' "$FM_BIN/freemixd" || { echo "NO VERDICT: this freemixd is a development build, whose frame times say nothing; build it without --dev"; exit 75; }
wasm_packages python3 procps
wasm_clang 19 "$CLANG_19"
wasm_modules cutter spin
code=0
FM_MODULES="$modules" timeout 240 python3 -B tools/e2e/wasm_load.py || code=$?
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "wasm load"
