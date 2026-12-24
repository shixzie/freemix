# Sourced after pipewire_lib.sh by the scripts that use a real desktop's portal.
export XDG_SESSION_TYPE=wayland
W=1280; H=720
TOKEN() { echo "$XDG_STATE_HOME/freemix/screen-$1.token"; }
stop() { kill "$1" 2>/dev/null || true; n=0; while kill -0 "$1" 2>/dev/null && [ "$n" -lt 30 ]; do n=$((n + 1)); sleep 0.1; done; kill -KILL "$1" 2>/dev/null || true; wait "$1" 2>/dev/null || true; }
# wait_socket: the compositor's socket under this name accepts connections.
wait_socket() { until_ok 150 "compositor on $1" /usr/bin/python3 -c "import socket,sys; socket.socket(socket.AF_UNIX).connect('$XDG_RUNTIME_DIR/$1')"; }
portal_facts() {
    busctl --address="$DBUS_SESSION_BUS_ADDRESS" get-property org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop \
        org.freedesktop.portal.ScreenCast "$1" | cut -d' ' -f2
}
show() { # SECONDS NAME CURSOR [SLOT] [CROP]: a capture that must give pictures
    run_for "$1" "$2" screen portal "${4:-1}" "${W}x$H" 30 "$3" ${5:+"$5"}
    [ -s "$FM_WORK/$2.raw" ] || { cat "$FM_WORK/$2.err" >&2; grep screencopy "$FM_WORK/portal.log" >&2; for g in portal wireplumber; do tail -n 14 "$FM_WORK/$g.log" >&2; done; fail "$2: no picture (exit $CODE)"; }
}
SEEN="
import collections
f = frames(W + '/%s.raw', $W, $H); print('  ', len(f), 'pictures,', len(set(f)), 'different')
def common(p): return collections.Counter(p[i:i + 4] for i in range(0, len(p), 4 * 101)).most_common(1)[0][0]
"
seen() { printf '%s' "$SEEN" | sed "s/%s/$1/"; }
