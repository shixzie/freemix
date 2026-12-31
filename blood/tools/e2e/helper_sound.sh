#!/bin/sh
# VJ-006. What a live ISF effect hears: level, envelope, attack, eight bands, spectrum and waveform of Program and of a project
# bus on which two paths meet, each recorded picture against the sound recorded beside it, at 29.97 and 59.94.
#   helper_sound.sh load    1920x1080 at 29.97 with two films in six layers below: HELPER_SIZE=1280x720, HELPER_FPS=25 change that
# What it does not show: FFGL plug-ins (visual_plugins.sh, which needs GLEW), gain that follows by itself, and a graphics card.
# The attack is judged after silence only. A helper that misses its turn leaves the layer plain. That is counted and printed, and
# with fewer than half of the pictures drawn the run cannot judge.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
need_binary freemix-fx-host
# The helper says which of the system's libraries do not open. An older one does not know the question.
missing=$("$FM_BIN/freemix-fx-host" --libraries 2>/dev/null | sed -n 's/ missing$//p')
case "$missing" in *EGL*) lacks "libegl1 (Fedora: mesa-libEGL), for visual effects" ;; esac
python3 -B tools/e2e/helper_sound_tests.py || fail "the judge does not hear what it must hear"
code=0
python3 -B -u tools/e2e/helper_sound.py "$@" || code=$?
[ "$code" != 77 ] || exit 77 # It cannot judge, and has said why.
[ "$code" = 0 ] || fail "helper_sound: see above"
pass "helper_sound"
