#!/bin/sh
# Auto key of a real daemon (SW-008): a noisy, unevenly lit green or blue screen with a person-coloured block in front
# is a scene's layer. The agent CLI asks for a key, sets it just as it came, and the layer's still shows the backing
# gone and the block untouched. A grey picture and a missing layer are refused. Two recordings show the same on Program: a
# scene drawn once ("Precompose") and its unmarked twin, whose blue and green screens are keyed one after the other.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
/usr/bin/python3 tools/e2e/auto_key_daemon.py || fail "auto key of a real daemon"
echo "PASS auto_key_daemon"
