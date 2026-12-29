#!/bin/sh
# VJ-004. Saved curves on every kind of layer target, judged picture by picture from a recording without loss: 22 targets of place,
# crop, mask and matte, 16 of keys, 10 of effects, 30 of the grade, and 15 kinds of curves. `helper` judges the control of a live
# effect helper instead. MOTION_SIZE=1920x1080 draws a full canvas; MOTION_PARTS and MOTION_FPS choose a part and a frame rate.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
if [ "${1:-}" = helper ]; then
    need_binary freemix-fx-host
    # The helper says which of the system's libraries do not open. An older one does not know the question.
    missing=$("$FM_BIN/freemix-fx-host" --libraries 2>/dev/null | sed -n 's/ missing$//p')
    case "$missing" in ?*) lacks "libegl1 (Fedora: mesa-libEGL), for visual effects" ;; esac
fi
python3 -B tools/e2e/modulation_targets_tests.py || fail "the judge does not see what it must see"
code=0
python3 -B -u tools/e2e/modulation_targets.py "$@" || code=$?
[ "$code" != 77 ] || exit 77 # It cannot judge, and has said why.
[ "$code" = 0 ] || fail "modulation_targets: see above"
pass "modulation_targets"
