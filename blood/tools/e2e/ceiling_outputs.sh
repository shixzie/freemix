#!/bin/sh
# The true-peak ceiling of everything that is no recording and no stream (AU-005), measured where the sound arrives, with
# FFmpeg's ebur128 as the judge and the hostile sound of ceiling_daemon.sh: an OMT receiver of our own, the FFmpeg stand-in of a
# DeckLink card, the virtual microphone, a capture node's loudspeaker (the path of guests and telephones too), and the packets
# of the listening page. Once without any ceiling, as a project of an earlier version has it, and once with -6 dBTP for each.
# FM_RUNS (3) times. Needs freemixd, freemix-cli, freemix-capture-node, freemix-desktop and freemix-adapter-decklink in $FM_BIN.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
for name in freemixd freemix-cli freemix-capture-node freemix-desktop freemix-adapter-decklink; do need_binary $name; done
PATH="$FM_BIN:$PATH"; export PATH
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
need python3 pacat parec ffmpeg
[ -x /usr/bin/ffmpeg ] && [ -x /usr/bin/python3 ] || fail "the adapter runs with PATH=/usr/bin:/bin and needs ffmpeg and python3 there"
start_session
for sink in fm_speaker fm_other; do pactl load-module module-null-sink "sink_name=$sink" rate=48000 channels=2 channel_map=front-left,front-right >/dev/null; done
pactl set-default-sink fm_other
cp tools/e2e/node_talker.py "$FM_WORK/talker"; chmod 755 "$FM_WORK/talker"
make_tokens
export OPERATOR VIEWER
PACAT=$(readlink -f "$(command -v pacat)") PYTHONPATH=tools/e2e python3 -B tools/e2e/ceiling_outputs.py
