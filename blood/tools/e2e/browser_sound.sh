#!/bin/sh
# The sound of live web pages (IN-013) on a real PipeWire session with its PulseAudio server: each page run has an
# output of its own, lip sync on Program over a minute, mute and level, and nothing left behind.
# See browser_lib.sh for what it needs. It needs a sound server as well.
# Outside its work folder it changes a folder in /tmp and the user fmbrowser, and puts it back at its end.
. tools/e2e/browser_lib.sh
# BROWSER_SOUND_SERVER=pulseaudio takes PulseAudio itself in its place.
if [ "${BROWSER_SOUND_SERVER:-}" = pulseaudio ]; then add_packages pulseaudio pulseaudio-utils; else add_packages dbus pipewire pipewire-pulse wireplumber pulseaudio-utils; fi
in_room browser_sound.py
