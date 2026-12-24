#!/bin/sh
# A mute on a running show (AU-001): the real daemon plays a tone from a file through FFmpeg, and a script
# mutes and unmutes its strip at random moments while a recording, an SRT stream, an aux output on a sound device
# and a real Chromium guest take the sound. Every one of them has to lose the tone within the 5 ms fade, and
# nothing may click.
#   MUTES (200) times; MUTE_SEED (1) for other moments
# Needs freemixd and freemix-cli in $FM_BIN, as root for apt.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-cli
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils chromium libnss3-tools python3-numpy
need ffmpeg ffprobe python3 parec pacat chromium certutil
ffmpeg -hide_banner -protocols 2>/dev/null | grep -qw srt || fail "this FFmpeg has no SRT"
start_session
STEREO=front-left,front-right
pactl load-module module-null-sink sink_name=fm_aux channels=2 channel_map=$STEREO rate=48000 format=float32le >/dev/null
pactl load-module module-null-sink sink_name=fm_other channels=2 channel_map=$STEREO >/dev/null
pactl set-default-sink fm_other
PACAT=$(readlink -f "$(command -v pacat)"); export PACAT
export PYTHONPATH=tools/e2e
timeout "${MUTE_LIMIT:-900}" /usr/bin/python3 -B tools/e2e/mute_daemon.py "${MUTES:-200}" "${MUTE_SEED:-1}" || {
    pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true
    fail "mute on a running show"
}
echo "PASS mute_daemon"
