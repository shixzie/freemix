#!/bin/sh
# Sound back to a capture node (AU-008) with the real daemon and the real node, sealed: what the studio says to the
# operator of a node's camera plays on that machine's own speaker, a named PipeWire sink, and never the camera's own
# microphone, unless the relay's file asks for it. FM_RUNS (3) times over. Needs freemixd, freemix-cli and freemix-capture-node in $FM_BIN.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
for name in freemixd freemix-cli freemix-capture-node; do need_binary $name; done
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
need python3 pacat parec ffmpeg
start_session
for sink in fm_speaker fm_other; do pactl load-module module-null-sink "sink_name=$sink" channels=2 channel_map=front-left,front-right >/dev/null; done
pactl set-default-sink fm_other
cp tools/e2e/node_talker.py "$FM_WORK/talker"; chmod 755 "$FM_WORK/talker"
make_tokens
export OPERATOR VIEWER
PACAT=$(readlink -f "$(command -v pacat)") PYTHONPATH=tools/e2e python3 -B tools/e2e/node_return.py
[ -z "$(pgrep -f 'client-name=FreeMix' || true)" ] || fail "a player is left"
pass "no player is left"
