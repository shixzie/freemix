#!/bin/sh
# IN-028, RC-004: system-wide keys of a real X server hold and stop a PTZ camera through freemix-desktop, keymap listen and the
# real daemon. xdotool presses them; the camera is a model on the network, judged by its motors.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli; need_binary freemix-desktop
need python3
export DEBIAN_FRONTEND=noninteractive
if ! command -v Xvfb >/dev/null || ! command -v xdotool >/dev/null || ! command -v xprop >/dev/null || ! command -v setxkbmap >/dev/null; then
    apt-get -o DPkg::Lock::Timeout=180 update -qq >"$FM_WORK/apt.log" 2>&1 || true
    apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends xvfb xdotool x11-utils x11-xkb-utils xkb-data >>"$FM_WORK/apt.log" 2>&1 ||
        lacks "Xvfb and xdotool, which could not be installed: $(tail -n 1 "$FM_WORK/apt.log")"
fi
unset WAYLAND_DISPLAY
Xvfb :74 -screen 0 800x600x24 -nolisten tcp >"$FM_WORK/xvfb.log" 2>&1 & X=$!
trap 'code=$?; trap - EXIT; kill "$X" 2>/dev/null || true; exit "$code"' EXIT
DISPLAY=:74; export DISPLAY
n=0; until xprop -root >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 100 ] || fail "Xvfb did not start"; sleep 0.1; done
setxkbmap us
pick_ports
exec_code=0
python3 -B tools/e2e/ptz_keys.py x11 "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$CONTROL" || exec_code=$?
exit "$exec_code"
