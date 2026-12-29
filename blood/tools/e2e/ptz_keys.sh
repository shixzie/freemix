#!/bin/sh
# IN-028, RC-004: keys of a console move, stop, recall and keep a PTZ camera through the real daemon. The keys go through
# Studio's own session code, without a window; the camera is a model on the network, judged by its motors.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli
need python3
pick_ports
exec_code=0
python3 -B tools/e2e/ptz_keys.py keys "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$CONTROL" || exec_code=$?
exit "$exec_code"
