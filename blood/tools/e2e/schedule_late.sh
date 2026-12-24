#!/bin/sh
# How far behind its schedule an item is that a new daemon joins late (OR-015), measured in 30 starts of the daemon.
# The bound here is the one of schedule_restart.py.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/schedule_late.py "${1:-30}"
