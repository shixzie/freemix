#!/bin/sh
# A Linux desktop as a capture node: the built node takes a real X server's screen and one window
# and sends them, sealed and compressed, to the studio's relay code in another process.
. tools/e2e/lib.sh
. tools/e2e/relay_run.sh
HERE="$PWD/tools/e2e"
export DEBIAN_FRONTEND=noninteractive
if ! command -v Xvfb >/dev/null || ! command -v openbox >/dev/null || ! /usr/bin/python3 -c 'import Xlib' 2>/dev/null; then
    apt-get -o DPkg::Lock::Timeout=180 update -qq >"$FM_WORK/apt.log" 2>&1 || true
    apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends xvfb x11-utils x11-xserver-utils openbox python3-xlib >>"$FM_WORK/apt.log" 2>&1 ||
        { tail -n 5 "$FM_WORK/apt.log" >&2; fail "the X11 packages could not be installed"; }
fi
need Xvfb xprop xsetroot openbox ffmpeg python3 blood
build_release
unset WAYLAND_DISPLAY
code=0; env -u DISPLAY "$NODE" relay-sources >"$FM_WORK/none.txt" 2>&1 || code=$?
[ "$code" -ne 0 ] && grep -q 'needs a local X11 session' "$FM_WORK/none.txt" || fail "without a display the node says what it needs"
pass "without a display the node says what it needs"

DISPLAY=":73"; export DISPLAY
Xvfb "$DISPLAY" -screen 0 1280x720x24 -nolisten tcp >"$FM_WORK/xvfb.log" 2>&1 & PIDS="$PIDS $!"
n=0; until xprop -root >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 100 ] || fail "Xvfb starts"; sleep 0.1; done
openbox >"$FM_WORK/openbox.log" 2>&1 & PIDS="$PIDS $!"
n=0; until xprop -root _NET_CLIENT_LIST 2>/dev/null | grep -q '#'; do n=$((n + 1)); [ $n -lt 100 ] || fail "a window manager starts"; sleep 0.1; done
xsetroot -solid '#336699'
mkfifo "$FM_WORK/quad.in"
/usr/bin/python3 "$HERE/x11_window.py" 100 80 320 240 "Quad A" <"$FM_WORK/quad.in" >"$FM_WORK/quad.out" 2>"$FM_WORK/quad.err" & PIDS="$PIDS $!"
exec 9>"$FM_WORK/quad.in"
until_line 10 "$FM_WORK/quad.out" ready || { tail -n 5 "$FM_WORK/quad.err" "$FM_WORK/openbox.log" >&2; fail "the coloured window opens"; }
echo "warp 1200 650" >&9
until_line 10 "$FM_WORK/quad.out" done || fail "the pointer moves away"

/usr/bin/python3 "$HERE/relay_motion.py" 700 200 2>"$FM_WORK/motion.err" & PIDS="$PIDS $!"
"$NODE" relay-sources >"$FM_WORK/sources.txt" 2>&1 || { cat "$FM_WORK/sources.txt" >&2; fail "the node lists this desktop"; }
sed 's/^/  /' "$FM_WORK/sources.txt"
WINDOW=$(xprop -root _NET_CLIENT_LIST | grep -o '0x[0-9a-f]*' | head -n 1)
WINDOW=$((WINDOW))
grep -q "$WINDOW" "$FM_WORK/sources.txt" && grep -q 'Quad A' "$FM_WORK/sources.txt" && grep -q '1280' "$FM_WORK/sources.txt" || fail "the screen and the window are listed"
pass "the node lists the screen and the window of a real X server"

CODE=$("$PROBE" code "$STUDIO")
"$PROBE" approve "$STUDIO" desk "$("$NODE" relay-code --key-dir "$KEYS")" screen >/dev/null
# take KEY WIDTH HEIGHT NAME NODE_OPTIONS...: 8 seconds of one source; its first picture goes to NAME.ppm.
take() {
    key=$1; w=$2; h=$3; name=$4; shift 4
    : >"$OUT"
    "$PROBE" listen "$STUDIO" 127.0.0.1 0 desk "$key" "$w" "$h" 60 "$FM_WORK/$name.ppm" >"$OUT" 2>&1 & PROBE_PID=$!; PIDS="$PIDS $PROBE_PID"
    until_line 10 "$OUT" '^listening' || fail "the studio end listens"
    "$NODE" relay --studio "127.0.0.1:$(sed -n 's/^listening //p' "$OUT")" --studio-code "$CODE" --key-dir "$KEYS" --node-id desk \
        --pictures compressed "$@" >"$NLOG" 2>&1 </dev/null & NODE_PID=$!; PIDS="$PIDS $NODE_PID"
    until_line 20 "$OUT" 'live=true' || fail "$name is live"
    until_line 20 "$OUT" 'good=[1-9]' || fail "$name sends pictures"
    sleep 2; from=$(($(wc -l <"$OUT") + 1)); sleep 6
}
leave() {
    kill -TERM "$NODE_PID"; code=0; wait "$NODE_PID" || code=$?
    [ "$code" -eq 0 ] || fail "the node ends cleanly (got $code)"
    kill "$PROBE_PID"; wait "$PROBE_PID" 2>/dev/null || true
}
speed() {
    tail -n "+$from" "$OUT" | python3 -c '
import re, statistics, sys
rows = [dict(re.findall(r"(\w+)=(\S+)", l)) for l in sys.stdin if l.startswith("pictures ")]
get = lambda k: [int(r[k]) for r in rows]
print("  %.1f pictures/s, %.2f Mbit/s, worst delay from capture to decoded picture %d ms" % (statistics.mean(get("fps")), statistics.mean(get("kbit")) / 1000, max(get("delay_ms"))))
sys.exit(0 if statistics.mean(get("fps")) >= float(sys.argv[1]) and max(get("delay_ms")) <= 120 and rows[-1]["coding"].endswith("Vmx") else 1)' "$2" || fail "$1"
}
# colours NAME PPM W H ROWS: Python (x, y, RGB) places that must match within 6 levels.
colours() {
    python3 - "$2" "$3" "$4" "$5" <<'PY' || fail "$1"
import sys
data = open(sys.argv[1], "rb").read(); w, h = int(sys.argv[2]), int(sys.argv[3])
assert data.startswith(b"P6\n%d %d\n255\n" % (w, h)), data[:20]
pix = data[len(data) - w * h * 3:]
worst = 0
for x, y, want in eval(sys.argv[4]):
    for dy in range(-3, 4):
        for dx in range(-3, 4):
            at = ((y + dy) * w + x + dx) * 3
            worst = max(worst, *(abs(pix[at + c] - (want >> (16 - 8 * c) & 255)) for c in range(3)))
print("  worst difference at the checked places: %d of 255" % worst)
sys.exit(0 if worst <= 6 else 1)
PY
}
QUADS='[(X+80,Y+60,0xC82020),(X+240,Y+60,0x20C820),(X+80,Y+180,0x2020C8),(X+240,Y+180,0xC8C820)'
take screen:1 1280 720 screen --screen 1
colours "the screen's colours" "$FM_WORK/screen.ppm" 1280 720 "$(echo "$QUADS" | sed 's/X/100/g; s/Y/80/g'),(20,20,0x336699),(1000,600,0x336699)]"
[ -s "$FM_WORK/motion.err" ] && { cat "$FM_WORK/motion.err" >&2; fail "something moves on the screen"; }
speed "the screen keeps its rate" 24
leave
pass "the 1280x720 screen arrived sealed and compressed with the right colours in the right places"
take "window:$WINDOW" 320 240 window --window "$WINDOW"
colours "the window's colours" "$FM_WORK/window.ppm" 320 240 "$(echo "$QUADS" | sed 's/X/0/g; s/Y/0/g')]"
speed "a still window is refreshed" 1
echo "  (nothing moves in this window, so only refreshes are sent)"
pass "the window arrived alone, without the desktop around it"
echo close >&9
until_line 15 "$OUT" 'live=false' || fail "closing the window ends its stream"
pass "closing the window ends its stream, and the node goes on"
leave
sleep 1
pgrep -f "x11grab.*$DISPLAY" >/dev/null && fail "a capture process was left behind"
pass "no capture process is left behind"
