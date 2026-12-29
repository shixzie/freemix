#!/bin/sh
# Eight overlay channels on air at once over four outputs that each show and carry something else (SW-005, SW-012): Program, an
# input, a mix and a grid of whole outputs, two recorded and two streamed. Every picture and the sound of each are judged.
. tools/e2e/lib.sh
need ffmpeg python3
need_ffmpeg rtmp
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/overlay_outputs.py --self-test
python3 -B tools/e2e/overlay_outputs.py
