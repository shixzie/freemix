#!/bin/sh
# What MultiView panels cost the show (SW-011): eight 1080p30 movies on two walls while Program is recorded, 60 s each without a
# panel, with two that ask as Studio does, and with 18 viewers who ask for another size every time. The time of a tick and what it
# left out come from the daemon's own count; the time from a cut to the tally on a panel is measured here. Its numbers judge, so it
# needs a quiet machine and optimised programs.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/wall_load.py --self-test
python3 -B tools/e2e/wall_load.py
