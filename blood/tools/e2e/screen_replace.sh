#!/bin/sh
# An input whose window was closed gets another window while the show runs (IN-011): a real X server, the daemon,
# and the same words an operator types. The Program picture is judged, not only the status.
. tools/e2e/lib.sh
need_binary freemixd
need_binary freemix-cli
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
PIDS=""
stop_all() { code=$?; exec 9>&-; for p in $PIDS $DAEMON; do kill "$p" 2>/dev/null || true; done; exit "$code"; }
trap stop_all EXIT
export DEBIAN_FRONTEND=noninteractive
if ! command -v Xvfb >/dev/null || ! command -v xterm >/dev/null || ! command -v openbox >/dev/null || ! /usr/bin/python3 -c 'import Xlib' 2>/dev/null; then
    apt-get -o DPkg::Lock::Timeout=180 update -qq >"$FM_WORK/apt.log" 2>&1 || true
    apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends xvfb xterm x11-utils x11-xserver-utils openbox python3-xlib xfonts-base >>"$FM_WORK/apt.log" 2>&1 ||
        { tail -n 5 "$FM_WORK/apt.log" >&2; fail "the X11 packages could not be installed"; }
fi
need Xvfb xterm xprop openbox ffmpeg curl
unset WAYLAND_DISPLAY

DISPLAY=:75; export DISPLAY
Xvfb "$DISPLAY" -screen 0 800x600x24 -nolisten tcp >"$FM_WORK/xvfb.log" 2>&1 & PIDS="$PIDS $!"
n=0; until xprop -root >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 100 ] || fail "Xvfb did not start"; sleep 0.1; done
openbox >"$FM_WORK/openbox.log" 2>&1 & PIDS="$PIDS $!"
n=0; until xprop -root _NET_CLIENT_LIST | grep -q '#'; do n=$((n + 1)); [ $n -lt 100 ] || fail "no window manager"; sleep 0.1; done
quad() { # opens the window with four colours; its commands go to descriptor 9
    exec 9>&-; rm -f "$FM_WORK/quad.in"; mkfifo "$FM_WORK/quad.in"
    /usr/bin/python3 tools/e2e/x11_window.py 40 40 320 240 "Quad A" <"$FM_WORK/quad.in" >"$FM_WORK/quad.out" 2>"$FM_WORK/quad.err" & PIDS="$PIDS $!"
    exec 9>"$FM_WORK/quad.in"
    n=0; until grep -q ready "$FM_WORK/quad.out"; do n=$((n + 1)); [ $n -lt 100 ] || fail "the test window did not open"; sleep 0.1; done
}
quad
xterm -bg '#C86420' -fg '#C86420' -cr '#C86420' -geometry 60x20+420+300 -T "Notes" -e sleep 600 & PIDS="$PIDS $!"

make_tokens; pick_ports
mkdir -p "$FM_WORK/home" "$FM_WORK/station"
HOME="$FM_WORK/home" FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" FREEMIX_ADMIN_TOKEN="$ADMIN" \
    "$FM_BIN/freemixd" serve "$BUNDLE" --native-media --port "$HTTP_PORT" --control-listen "$CONTROL" --admissions "$FM_WORK/station/admissions.json" >>"$LOG" 2>&1 & DAEMON=$!
n=0; until [ "$(api "$VIEWER" GET /api/status)" = 200 ]; do kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended"; n=$((n + 1)); [ $n -lt 150 ] || fail "not ready"; sleep 0.2; done

cli() { FREEMIX_CONTROL_TOKEN="$TOKEN" "$FM_BIN/freemix-cli" remote "$CONTROL" "$@"; }
admin() { TOKEN=$ADMIN; cli "$@" >"$FM_WORK/cli.out" 2>&1 || { cat "$FM_WORK/cli.out" >&2; fail "$*"; }; }
number() { TOKEN=$ADMIN; cli source | sed -n "s/^source id=\([0-9]*\) name=\"$1\".*/\1/p"; }
row() { # EXPRESSION over r, the status of input 21
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -c "
import json, sys; r = ([x for x in json.load(open('$FM_WORK/body'))['inputs'] if x['input'] == 21] or [{}])[0]; $1"; }
until_row() { n=0; until row "sys.exit(not ($2))"; do n=$((n + 1)); [ $n -lt 150 ] || { row "print(r)" >&2; fail "$1"; }; sleep 0.1; done; row "print('  ', {k: r.get(k) for k in ('state', 'fault', 'offline')})"; }
program() { # NAME of what Program must show, within 10 seconds: quad, notes or black
    n=0
    while :; do
        [ "$(api "$VIEWER" GET /api/monitor/program)" = 200 ] || fail "no Program picture"
        ffmpeg -v error -y -i "$FM_WORK/body" -vf scale=640:360,format=rgb24 -f rawvideo "$FM_WORK/program.rgb" || fail "a Program picture that cannot be read"
        SEEN=$(/usr/bin/python3 -c "
d = open('$FM_WORK/program.rgb', 'rb').read(); at = lambda x, y: tuple(d[(y * 640 + x) * 3:][:3])
spots = [at(250, 90), at(390, 90), at(250, 270), at(390, 270)]
is_ = lambda want: all(max(abs(a - b) for a, b in zip(s, w)) < 24 for s, w in zip(spots, want))
print('quad' if is_([(200, 32, 32), (32, 200, 32), (32, 32, 200), (200, 200, 32)]) else 'notes' if is_([(200, 100, 32)] * 4) else 'black' if is_([(0, 0, 0)] * 4) else spots)")
        [ "$SEEN" != "$1" ] || { echo "   Program shows: $SEEN"; return 0; }
        n=$((n + 1)); [ $n -lt 40 ] || fail "Program shows $SEEN and not $1"; sleep 0.25
    done
}

KEY=0
preview() { KEY=$((KEY + 1)); [ "$(api "$OPERATOR" POST /api/switch/preview "{\"input\":$1,\"idempotency_key\":\"replace-window-$KEY\"}")" = 200 ] || fail "preview $1: $(cat "$FM_WORK/body")"; }
cut() { KEY=$((KEY + 1)); [ "$(api "$OPERATOR" POST /api/switch/cut "{\"idempotency_key\":\"replace-window-$KEY\"}")" = 200 ] || fail "cut: $(cat "$FM_WORK/body")"; }
on_air() { preview "$1"; cut; }
off_air() { cut; preview 2; } # a source is replaced only when it is on neither Program nor Preview; the cut brings input 1 back

admin source admit First window "Quad A" 30
admin input add 21 Slides "admission:$(number First)"
until_row "the first window plays" "r.get('state') == 'playing'"
on_air 21
program quad
pass "a window that the operator admitted is on Program"

echo close >&9
until_row "the closed window is reported" "r.get('fault') == 'target_gone' and r.get('state') != 'playing'"
program black
pass "a closed window is reported and leaves no old picture on Program"

admin source admit Second window "Notes" 30
TOKEN=$ADMIN; cli input replace 21 "admission:$(number Second)" >"$FM_WORK/cli.out" 2>&1 && fail "a source on Program was replaced"
grep -q 'off air' "$FM_WORK/cli.out" || { cat "$FM_WORK/cli.out" >&2; fail "the refusal does not say what to do"; }
off_air; admin input replace 21 "admission:$(number Second)"; on_air 21
until_row "the second window plays" "r.get('state') == 'playing' and not r.get('fault')"
program notes
pass "the same input shows another window, without a restart; on air it is refused, and the refusal says to take it off first"

# The admission holds the window that was closed, not any later one with its title, until somebody lets it look again.
quad
off_air; admin source check "$(number First)"; admin input replace 21 "admission:$(number First)"; on_air 21
until_row "the reopened window plays" "r.get('state') == 'playing' and not r.get('fault')"
program quad
pass "the first window, opened again, comes back through its old admission after source check"
kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended"
echo close >&9; exec 9>&-
kill -TERM "$DAEMON"; CODE=0; wait "$DAEMON" || CODE=$?; DAEMON=""
[ "$CODE" = 0 ] || fail "the daemon stopped with $CODE"
sleep 0.5; [ -z "$(pgrep -f 'x11grab.*:75' || true)" ] || fail "a capture child is left"
pass "the daemon stops by itself and leaves no capture behind"
echo "PASS screen_replace"
