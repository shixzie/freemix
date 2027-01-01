#!/bin/sh
# VJ-001, 002, 004, 006. One recorded scene, one plain sample per missed turn.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe cc
need_binary freemixd
need_binary freemix-cli
need_binary freemix-fx-host
# The helper says which of the system's libraries do not open, and whether Landlock is there. An older one does not know the question.
missing=$("$FM_BIN/freemix-fx-host" --libraries 2>/dev/null | sed -n 's/ missing$//p')
case "$missing" in *landlock*) lacks "Landlock (Linux 5.13 or newer), for the confinement of visual effects" ;; *GLEW*) lacks "libglew2.2 or libglew2.3 (Fedora: libGLEW), for FFGL plug-ins" ;; ?*) lacks "libegl1 (Fedora: mesa-libEGL), for visual effects" ;; esac
python3 -B -u tools/e2e/visual_plugins.py || fail "visual plug-ins on Program"
pass "visual_plugins"
