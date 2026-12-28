#!/bin/sh
# Hostile helpers against freemix.confine: each tries one thing, first without confinement, where it must work, then
# with each profile, where it must not. Also helpers that do not confine themselves, and kernels without the features.
# Needs the built freemix-confine-probe, python3, FFmpeg, Linux on x86-64 or arm64, and root. Without root it tries what a
# plain user can and ends as "not run here", never as passed.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemix-confine-probe
code=0
python3 -B tools/e2e/confine_hostile.py "$FM_BIN/freemix-confine-probe" "$FM_WORK" || code=$?
[ "$code" != 77 ] || lacks "root: only the rows of a plain user were run, and they passed"
[ "$code" = 0 ] || fail "confine_hostile: see above"
pass "confine_hostile"
