#!/bin/sh
# VJ-001, VJ-002. An effect that is too slow leaves its layer plain and comes back; an edited shader waits for its effect to
# be drawn. The real daemon, its real helper and Mesa in software, judged on the recorded Program. ISF only, so no GLEW.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
need_binary freemix-fx-host
# The helper says which of the system's libraries do not open.
missing=$("$FM_BIN/freemix-fx-host" --libraries 2>/dev/null | sed -n 's/ missing$//p')
case "$missing" in *EGL*) lacks "libegl1 (Fedora: mesa-libEGL), for visual effects" ;; esac
python3 -B -u tools/e2e/visual_slow.py || fail "a slow effect and an edit that waits"
pass "visual_slow"
