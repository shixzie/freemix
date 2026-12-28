#!/bin/sh
# IN-028, RC-004: system-wide keys of a real X server hold and stop a PTZ camera through freemix-desktop, keymap listen and the
# real daemon. xdotool presses them; the camera is a model on the network, judged by its motors. Needs root only to install a
# missing package; what it cannot install ends it with NEEDS and 77, which is no pass.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli; need_binary freemix-desktop
need python3
missing=""
for pair in Xvfb:xvfb xdotool:xdotool xprop:x11-utils setxkbmap:x11-xkb-utils; do command -v "${pair%%:*}" >/dev/null 2>&1 || missing="$missing ${pair#*:}"; done
if [ -n "$missing" ]; then
    [ "$(id -u)" = 0 ] || lacks "root, to install$missing; nothing was tested"
    export DEBIAN_FRONTEND=noninteractive
    apt-get -o DPkg::Lock::Timeout=180 update -qq >"$FM_WORK/apt.log" 2>&1 || true
    # Only what is missing: naming the others would also upgrade them.
    apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends $missing >>"$FM_WORK/apt.log" 2>&1 ||
        lacks "$missing, which could not be installed ($(tail -n 1 "$FM_WORK/apt.log")); nothing was tested"
    need Xvfb xdotool xprop setxkbmap
fi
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
