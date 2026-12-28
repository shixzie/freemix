#!/bin/sh
# Stream Decks on a running show (Linux): the daemon, the program that holds the device, and a device that the
# kernel's uhid makes from this script. The /dev/hidraw node, its /sys files and its ioctls are the kernel's own;
# what answers behind them is written from the public descriptions of the reports, and is no Stream Deck.
# The Original's reports are too long for uhid, so that one is played over two pipes, and the Mini both ways.
#   STREAMDECK_SEED (1) for other presses; STREAMDECK_SHEET=Original,Xl prints the pictures of those models
# Needs freemixd, freemix-cli and freemix-surface-streamdeck in $FM_BIN and /dev/uhid, which needs root.
# Outside its work folder it changes the kernel's modules (uhid), and puts it back at its end.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-cli
need_binary freemix-surface-streamdeck
install_desktop python3-numpy python3-pil
need ffmpeg python3 cc
[ -c /dev/uhid ] || borrow_module uhid || true
[ -c /dev/uhid ] || lacks "/dev/uhid, which this kernel does not have or root must load: ${MODULE_SAID:-no reason}"
export PYTHONPATH=tools/e2e
timeout "${STREAMDECK_LIMIT:-600}" /usr/bin/python3 -B tools/e2e/streamdeck_daemon.py "${STREAMDECK_SEED:-1}" || {
    pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true
    pkill -KILL -f "$FM_BIN/freemix-surface-streamdeck" 2>/dev/null || true
    fail "a Stream Deck on a running show"
}
echo "PASS streamdeck_daemon"
