#!/bin/sh
# A press while an overlay is on its way: called back while it goes off, put off while it comes on, it goes on from the
# picture that is seen (SW-005). Through vMix and HTTP, judged in a recording of Program.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/overlay_turn.py --self-test
python3 -B tools/e2e/overlay_turn.py
