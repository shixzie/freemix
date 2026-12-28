#!/bin/sh
# IN-028, RC-004: system-wide keys of a real X server hold and stop a PTZ camera through freemix-desktop, keymap listen and the
# real daemon. xdotool presses them; the camera is a model on the network, judged by its motors. Needs no root
# and installs nothing: a missing package ends it with NEEDS and 77, which is no pass.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli; need_binary freemix-desktop
need python3
missing=""
for pair in Xvfb:xvfb xdotool:xdotool xprop:x11-utils setxkbmap:x11-xkb-utils pkill:procps; do command -v "${pair%%:*}" >/dev/null 2>&1 || missing="$missing ${pair#*:}"; done
[ -z "$missing" ] || lacks "the packages$missing; nothing was tested"
echo "VERSIONS xvfb $(dpkg-query -W -f='${Version}' xvfb), xdotool $(dpkg-query -W -f='${Version}' xdotool)"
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
