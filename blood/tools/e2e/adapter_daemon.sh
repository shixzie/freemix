#!/bin/sh
# IN-002, OR-008: the real daemon with the real camera and DeckLink adapters. No camera and no card is involved: the camera adapter
# reads its pictures from a pipe, and a stand-in (decklink_standin.py) takes the place of an FFmpeg with DeckLink support.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli; need_binary freemix-adapter-uvc; need_binary freemix-adapter-decklink
need_binary freemix-adapter-aja; need_binary freemix-adapter-bluefish
need python3
[ -x /usr/bin/ffmpeg ] && [ -x /usr/bin/python3 ] || fail "the adapters run with PATH=/usr/bin:/bin and need ffmpeg and python3 there"
[ -s tools/e2e/decklink_standin.py ] || fail "decklink_standin.py is missing"
pick_ports
/usr/bin/python3 -B tools/e2e/adapter_daemon.py "$FM_BIN" "$FM_WORK" "$HTTP_PORT"
