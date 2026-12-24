#!/bin/sh
# A strip group on a running show (AU-001): made, filled, played, refused and undone over the wire, while a recording
# takes each of its three strips on a track of its own. One mute of the group has to silence all three within the
# 5 ms fade and in the same block, and must leave everything beside them alone.
#   GROUP_MUTES (40) times; GROUP_SEED (1) for other moments
# Needs freemixd and freemix-cli in $FM_BIN, as root for apt.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-cli
install_desktop chromium libnss3-tools python3-numpy
need ffmpeg ffprobe python3 certutil
export PYTHONPATH=tools/e2e
timeout "${GROUP_LIMIT:-600}" /usr/bin/python3 -B tools/e2e/group_daemon.py "${GROUP_MUTES:-40}" "${GROUP_SEED:-1}" || {
    pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true
    fail "a strip group on a running show"
}
echo "PASS group_daemon"
