#!/bin/sh
# A press while an overlay is on its way: called back while it goes off, put off while it comes on, it goes on from the
# picture that is seen (SW-005). Through vMix and HTTP, judged in a recording of Program. Then cues, shortcuts and scripts on a
# channel with a wipe, which play it or cut as they say, and vMix functions in a recording of mix 2.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/overlay_turn.py --self-test
python3 -B tools/e2e/overlay_turn.py
python3 -B tools/e2e/overlay_turn.py --steps
python3 -B tools/e2e/overlay_turn.py --mixes
