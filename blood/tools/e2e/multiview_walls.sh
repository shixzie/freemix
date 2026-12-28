#!/bin/sh
# Two MultiView walls with their own order and mix, read as a panel reads them while the show cuts and every kind of cell is
# clicked (SW-011): each cell against its source, tally in the picture of the cut, a click goes to Preview and never to Program.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/multiview_walls.py
