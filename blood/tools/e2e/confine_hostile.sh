#!/bin/sh
# Hostile helpers against freemix.confine: each tries one thing, first without confinement, where it must work, then
# with each profile, where it must not. Also helpers that do not confine themselves, and kernels without the features.
# Needs the built freemix-confine-probe, python3, Linux on x86-64 or arm64.
. tools/e2e/lib.sh
need python3
need_binary freemix-confine-probe
python3 -B tools/e2e/confine_hostile.py "$FM_BIN/freemix-confine-probe" "$FM_WORK" || fail "confine_hostile: see above"
pass "confine_hostile"
