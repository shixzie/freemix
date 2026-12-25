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
portals_now() { echo "the portal's processes, and its last words:"; pgrep -af xdg-desktop-portal || true; tail -n 6 "$FM_WORK/xdp.log" "$FM_WORK/portal.log"; true; } >&2
show() { # SECONDS NAME CURSOR [SLOT] [CROP]: a capture that must give pictures
    run_for "$1" "$2" screen portal "${4:-1}" "${W}x$H" 30 "$3" ${5:+"$5"}
    [ -s "$FM_WORK/$2.raw" ] || { cat "$FM_WORK/$2.err" >&2; portals_now || true; grep screencopy "$FM_WORK/portal.log" >&2; for g in portal wireplumber; do tail -n 14 "$FM_WORK/$g.log" >&2; done; fail "$2: no picture (exit $CODE)"; }
}
SEEN="
import collections
f = frames(W + '/%s.raw', $W, $H); print('  ', len(f), 'pictures,', len(set(f)), 'different')
def common(p): return collections.Counter(p[i:i + 4] for i in range(0, len(p), 4 * 101)).most_common(1)[0][0]
"
seen() { printf '%s' "$SEEN" | sed "s/%s/$1/"; }

# The real daemon: share 1 of this desktop is input 1 on Program, and the daemon records Program itself.
daemon_bundle() {
    need_binary freemixd; PATH="$FM_BIN:$PATH"; export PATH
    make_tokens; daemon_serve --native-media; stop_daemon TERM
    python3 - "$BUNDLE/project.json" <<'P'
import json, sys
p = json.load(open(sys.argv[1])); project = p.get('project', p); row = project['inputs'][0]
row['kind'] = {'ScreenCapture': {'config': {'screen': 1, 'window': '', 'fps': 30, 'cursor': False, 'audio': False}}}
project['main_mix'] = {'desired_program': row['id'], 'desired_preview': project['inputs'][1]['id']}
json.dump(p, open(sys.argv[1], 'w'))
P
}
daemon_serve() { # ARGS...; a port of its own, because the last one may linger
    pick_ports
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 & DAEMON=$!; PIDS="$PIDS $DAEMON"
    n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended before it was ready"
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "the daemon was not ready within 30 seconds"; sleep 0.2
    done
}
daemon_record() { daemon_serve --native-media --allow-capture 1 --record-program "$FM_WORK/$1.mkv" --record-on-start; } # NAME
daemon_end() { # NAME: its recording as pictures of 320x180, ten a second
    stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
    file=$(find "$FM_WORK" -name "$1*.mkv" | head -1); [ -n "$file" ] || fail "no recording"
    ffmpeg -nostdin -loglevel error -i "$file" -vf fps=10,scale=320:180:flags=area -pix_fmt rgba -f rawvideo -y "$FM_WORK/$1.raw" || fail "the recording cannot be read"
    [ -z "$(pgrep -f 'freemix-desktop screen' || true)" ] || fail "a helper is left"
}
# `on(p)`: the desktop's background is there. `moved(p, q)`: the box of what changed between two pictures,
# below the desktop's own top bar.
PROGRAM="
f = frames(W + '/%s.raw', 320, 180)
at = [pixel(p, 320, 6, 170) for p in f]; on = [near(a, (32, 64, 96, 255), 8) for a in at]
def moved(p, q):
    s = [(x, y) for y in range(10, 180, 2) for x in range(0, 320, 2) if not near(pixel(p, 320, x, y), pixel(q, 320, x, y), 12)]
    return (min(x for x, y in s), min(y for x, y in s), max(x for x, y in s), max(y for x, y in s)) if s else None
print('   recording:', len(f), 'tenths,', sum(on), 'with the desktop;', ''.join('#' if o else '.' for o in on))
"
program() { printf '%s' "$PROGRAM" | sed "s/%s/$1/"; }
# The box in Program must be the size of the client's window: 250 of 1280 is 62 of 320.
MOVES="
late = [p for p, o in zip(f, on) if o][-20:]; box = [moved(late[i], late[i + 5]) for i in range(0, 15, 5)]; print('   what moves:', box)
assert len(late) == 20 and all(b and 30 <= b[2] - b[0] <= 80 and 30 <= b[3] - b[1] <= 80 for b in box)"
