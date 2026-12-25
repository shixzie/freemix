#!/bin/sh
# OR-008: 1 and 4 device outputs of Program at 1080p30 in NV12 and BGRA, in one show that is recorded. The DeckLink adapter runs
# with a stand-in for FFmpeg that throws the pictures away. Fails if a picture is lost or a tick is late; four BGRA outputs are
# only reported (LIMIT).
# Says what the show's frame work and the show thread cost. Programs named freemixd-old and freemix-adapter-decklink-old in $FM_BIN
# are measured beside the new ones. Needs an optimised build and a machine with nothing else to do.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli; need_binary freemix-adapter-decklink
need python3 ffmpeg ffprobe
pick_ports
/usr/bin/python3 -B tools/e2e/output_load.py "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$CONTROL" "${ADAPTER_SECONDS:-20}"
