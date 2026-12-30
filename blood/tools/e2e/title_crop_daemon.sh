#!/bin/sh
# GX-011 in the real daemon: an agent keys the crop of three bars of a title, which is then taken on air over black and taken
# off again while the show records. The first bar opens evenly, so its length in a recorded picture says how far the title has
# come; the second must be on its curve there, and the third open from its middle. The keys read back as sent, also after a restart.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/title_crop_daemon.py || fail "the keyed crop of a title in a real daemon"
echo "PASS title_crop_daemon"
