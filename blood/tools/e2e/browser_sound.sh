#!/bin/sh
# The sound of live web pages (IN-013) on a real PipeWire session with its PulseAudio server: each page run has an
# output of its own, lip sync on Program over a minute, mute and level, and nothing left behind.
# See browser_lib.sh for what it needs. It installs the sound server where that is missing.
. tools/e2e/browser_lib.sh
add_packages dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
in_room browser_sound.py
