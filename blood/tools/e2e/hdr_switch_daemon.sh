#!/bin/sh
# An HDR movie on Program whose conversion is switched off and on again (IN-004): what the list says, what Program shows, and
# how long its last picture stands meanwhile. Judged on the daemon's own recordings. The times are printed; the limits are wide.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/hdr_switch_daemon.py
