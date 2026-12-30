#!/bin/sh
# VJ-001, VJ-002. An effect that is too slow leaves its layer plain and comes back; an edited shader waits for its effect to
# be drawn. The real daemon, its real helper and Mesa in software, judged on the recorded Program. ISF only, so no GLEW.
#
# What proves what:
# - The 3 plain seconds after it was taken off show only that no late picture is shown. A late one never is, with or without
#   the rule for slow effects.
# - The return proves that rule: the pictures are in time again and must still stay plain until 50 of them were. Do not
#   shorten that part. After it the effect stays, with 3 plain pictures at most, so it does not flicker.
# - The control is the light effect on the layer beside it, in the same pictures: it keeps 90 % of its own. If it does not,
#   or if the recorder loses a picture, that is a finding about the daemon or the machine, not a limit to lower.
# - The scene goes back on the air in one step, a fade of one picture, and not through Preview: there it would be drawn, and
#   the edit that waits would warm up before anybody could see the old shader.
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
