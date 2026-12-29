#!/bin/sh
# IN-002: 1, 4 and 8 device adapters at 1080p30 in one show that is recorded, from devices that give NV12, YUY2 and BGRA.
# Fails if an input gives the show less than its full rate or a tick is late. ADAPTER_COUNTS and ADAPTER_PIXELS choose others.
# Says how many pictures reach the show, how much of the show's frame time is used and what the show thread and daemon cost.
# Needs an optimised build, a machine with nothing else to do and 8 cores. ADAPTER_SECONDS (40) for each of the runs.
# Needs a pipe of 1 MiB for each camera. The kernel refuses one to a plain user above /proc/sys/fs/pipe-max-size, or when all
# pipes of the account together hold more than /proc/sys/fs/pipe-user-pages-soft. Then it says NEEDS and ends with 77.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli; need_binary freemix-adapter-uvc
need python3 ffmpeg ffprobe
pick_ports
/usr/bin/python3 -B tools/e2e/adapter_load.py "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$CONTROL" "${ADAPTER_SECONDS:-40}"
