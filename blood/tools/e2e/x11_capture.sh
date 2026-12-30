#!/bin/sh
# Screen and window capture against a real X server (IN-011): Xvfb, a window manager, xterm and a
# window with known colours. Uses the daemon's own capture layer through freemix-screen-probe.
. tools/e2e/lib.sh
HERE="$PWD/tools/e2e"
PROBE="$FM_BIN/freemix-screen-probe"
need_binary freemix-screen-probe
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
PIDS=""
stop_all() { code=$?; exec 9>&- 2>/dev/null || true; for p in $PIDS; do kill "$p" 2>/dev/null || true; done; exit "$code"; }
trap stop_all EXIT

if ! command -v Xvfb >/dev/null || ! command -v xterm >/dev/null || ! command -v openbox >/dev/null || ! /usr/bin/python3 -c 'import Xlib' 2>/dev/null; then
    lacks_packages xvfb xterm x11-utils x11-xserver-utils openbox python3-xlib xfonts-base
fi
need Xvfb xterm xprop xwininfo xrandr xsetroot openbox ffmpeg python3 pgrep
echo "VERSIONS xvfb $(dpkg-query -W -f='${Version}' xvfb), $(ffmpeg -version | head -1 | cut -d' ' -f1-3), xterm $(dpkg-query -W -f='${Version}' xterm)"
unset WAYLAND_DISPLAY

judge() { python3 -c "
import sys
sys.path.insert(0, '$HERE')
from x11_judge import *
W = '$FM_WORK'
$2
" || fail "$1"; pass "$1"; }

quad() { # sends one command to the coloured window and waits until it is done
    echo "$*" >&9
    n=0
    WANT=$((WANT + 1))
    while [ "$(grep -c . "$FM_WORK/quad.out")" -lt "$WANT" ]; do n=$((n + 1)); [ $n -lt 100 ] || fail "the test window did not answer"; sleep 0.1; done
}

wait_line() { # FILE PATTERN
    n=0
    until grep -q "$2" "$1" 2>/dev/null; do n=$((n + 1)); [ $n -lt 200 ] || { tail -n 5 "$1" "${1%.*}.err" "$FM_WORK/xvfb.log" "$FM_WORK/quad.err" >&2; ps ax -o pid,args | grep -E "Xvfb|x11grab|screen-probe" | cut -c1-300 >&2; fail "no line with $2"; }; sleep 0.1; done
}

shared_pictures() { # segments that the capture process of this display has mapped
    for p in $(pgrep -f "x11grab.*$DISPLAY"); do cat "/proc/$p/maps" 2>/dev/null; done | grep -c SYSV || true
}

start_x() { # NUMBER [XVFB OPTIONS]
    DISPLAY=":$1"; export DISPLAY; shift
    Xvfb "$DISPLAY" -screen 0 800x600x24 -nolisten tcp "$@" >"$FM_WORK/xvfb.log" 2>&1 &
    X=$!; PIDS="$PIDS $X"
    n=0; until xprop -root >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 100 ] || fail "Xvfb did not start"; sleep 0.1; done
    openbox >"$FM_WORK/openbox.log" 2>&1 & PIDS="$PIDS $!"
    n=0; until xprop -root _NET_CLIENT_LIST | grep -q '#'; do n=$((n + 1)); [ $n -lt 100 ] || fail "no window manager"; sleep 0.1; done
    xsetroot -solid '#336699'
    rm -f "$FM_WORK/quad.in" "$FM_WORK/quad.out"; mkfifo "$FM_WORK/quad.in"; : >"$FM_WORK/quad.out"
    /usr/bin/python3 "$HERE/x11_window.py" 100 80 320 240 "Quad A" <"$FM_WORK/quad.in" >"$FM_WORK/quad.out" 2>"$FM_WORK/quad.err" &
    QUAD=$!; PIDS="$PIDS $QUAD"
    exec 9>"$FM_WORK/quad.in"
    WANT=1
    wait_line "$FM_WORK/quad.out" ready
    quad warp 700 550
}

record() { # NAME ARGS...
    name=$1; shift; mkdir -p "$FM_WORK/$name"
    kind=$1; what=$2; count=$3; limit=$4; shift 4
    CODE=0; "$PROBE" x11 "$kind" "$what" "$count" "$limit" "$FM_WORK/$name" "$@" >"$FM_WORK/$name.jsonl" 2>"$FM_WORK/$name.err" || CODE=$?
}

wait_crop() { # FILE WIDTH HEIGHT: until the newest picture was cut from an area of this size
    n=0
    until grep '"kind":"frame"' "$1" 2>/dev/null | tail -n 1 | grep -q "\"area_width\":$2,\"area_height\":$3,"; do n=$((n + 1)); [ $n -lt 200 ] || { tail -n 5 "$1" >&2; fail "no picture from an area of $2x$3"; }; sleep 0.1; done
}

# A crop is chosen to keep the rest of a window from being seen, so here every picture counts, from the first one on. The crop
# lies in the yellow quarter: 240,180 with 60x40. A smaller window cuts it to 30x30, a larger one gives all of it back, and the
# quarter is under it each time. Black is allowed after the first picture: it is the edge around the smaller part, and the
# window's own ground until its program has drawn again. Red, green, blue and the desktop are what must not be seen.
only_its_part() { # NAME WHAT
    mkdir -p "$FM_WORK/$1"
    "$PROBE" x11 window "Quad A" 100000 60000 "$FM_WORK/$1" 60x40 bare 240,180,60,40 >"$FM_WORK/$1.jsonl" 2>"$FM_WORK/$1.err" & P=$!; PIDS="$PIDS $P"
    wait_line "$FM_WORK/$1.jsonl" '"index":5,'
    quad size 270 210
    wait_crop "$FM_WORK/$1.jsonl" 30 30
    quad size 400 300
    wait_crop "$FM_WORK/$1.jsonl" 60 40
    sleep 1
    kill "$P" 2>/dev/null || true; wait "$P" 2>/dev/null || true
    n=0
    while pgrep -f "x11grab.*$DISPLAY" >/dev/null || pgrep -f "freemix-desktop x11 $DISPLAY" >/dev/null; do n=$((n + 1)); [ $n -lt 50 ] || fail "a capture child is left"; sleep 0.1; done
    quad size 320 240
    judge "$2" "
f = frames(lines(W + '/$1.jsonl')); sizes = []
for x in f:
    s = (x['area_width'], x['area_height'])
    if not sizes or sizes[-1] != s: sizes.append(s)
seen = [set(at(p, x, y) for y in range(40) for x in range(60)) for p in (ppm(x['file']) for x in f)]
print('  ', len(f), 'pictures', sizes, 'black in', sum((0, 0, 0) in s for s in seen))
wrong = [(f[i]['index'], sorted(s - {YELLOW, (0, 0, 0)})[:4]) for i, s in enumerate(seen) if s - {YELLOW, (0, 0, 0)}]
assert not wrong, ('colours from outside the crop', wrong[:5])
assert seen[0] == {YELLOW} and seen[-1] == {YELLOW}, (seen[0], seen[-1])
assert sizes == [(60, 40), (30, 30), (60, 40)], sizes"
}

start_x 71
xterm -geometry 40x10+450+330 -T "Term B" -e sleep 600 & PIDS="$PIDS $!"
sleep 1.5
"$PROBE" targets >"$FM_WORK/targets.jsonl" || { cat "$FM_WORK/targets.jsonl" >&2; fail "targets"; }
judge "a real X server lists its display and both windows with their places" "
r = lines(W + '/targets.jsonl')
d = [x for x in r if x['kind'] == 'display']; w = {x['title']: x for x in r if x['kind'] == 'window'}
print('  ', r)
assert len(d) == 1 and (d[0]['width'], d[0]['height']) == (800, 600)
q = w['Quad A']; assert (q['app'], q['x'], q['y'], q['width'], q['height'], q['visible']) == ('FmQuad', 100, 80, 320, 240, True)
assert w['Term B']['app'] == 'XTerm' and w['Term B']['pid'] > 1"

record display display 1 3 15000 800x600 bare
judge "display pixels are what was drawn" "
f = frames(lines(W + '/display.jsonl')); assert len(f) == 3 and f[0]['area_width'] == 800
p = ppm(f[-1]['file'])
assert at(p, 5, 5) == ROOT and at(p, 790, 590) == ROOT, (at(p, 5, 5),)
assert [at(p, 110, 90), at(p, 410, 90), at(p, 110, 310), at(p, 410, 310)] == [RED, GREEN, BLUE, YELLOW]
assert at(p, 99, 90) == ROOT and at(p, 100, 80) == RED and at(p, 419, 319) == YELLOW and at(p, 420, 319) == ROOT"

record crop display 1 1 15000 64x48 bare 228,176,64,48
judge "a display crop is exactly that rectangle" "
f = frames(lines(W + '/crop.jsonl'))[0]; assert (f['area_width'], f['area_height']) == (64, 48)
p = ppm(f['file']); whole = ppm(frames(lines(W + '/display.jsonl'))[-1]['file'])
assert all(at(p, x, y) == at(whole, 228 + x, 176 + y) for y in range(48) for x in range(64))
assert at(p, 0, 0) == RED and at(p, 63, 0) == GREEN and at(p, 0, 47) == BLUE and at(p, 63, 47) == YELLOW"

record window window "Quad A" 2 15000 320x240 bare
judge "a window capture holds the window only" "
f = frames(lines(W + '/window.jsonl')); p = ppm(f[-1]['file'])
assert (f[-1]['area_width'], f[-1]['area_height']) == (320, 240)
assert at(p, 0, 0) == RED and at(p, 319, 0) == GREEN and at(p, 0, 239) == BLUE and at(p, 319, 239) == YELLOW
assert set(at(p, x, y) for x in range(0, 320, 5) for y in range(0, 240, 5)) == {RED, GREEN, BLUE, YELLOW}"

record windowcrop window "Quad A" 1 15000 40x20 bare 150,110,40,20
judge "a window crop counts from the window's corner" "
f = frames(lines(W + '/windowcrop.jsonl'))[0]; p = ppm(f['file'])
assert at(p, 9, 9) == RED and at(p, 10, 9) == GREEN and at(p, 9, 10) == BLUE and at(p, 10, 10) == YELLOW"

only_its_part cropped "no picture of a cropped window holds anything from outside the crop, over two changes of its size"

quad warp 180 140
record with window "Quad A" 2 15000 320x240 cursor
record without window "Quad A" 2 15000 320x240 bare
judge "the pointer is drawn only when asked for, at its place" "
a = ppm(frames(lines(W + '/with.jsonl'))[-1]['file']); b = ppm(frames(lines(W + '/without.jsonl'))[-1]['file'])
d = differing(a, b); print('   pointer pixels', len(d), 'x', min(x for x, _ in d), max(x for x, _ in d), 'y', min(y for _, y in d), max(y for _, y in d))
assert 10 < len(d) < 2500 and all(80 - 32 <= x <= 80 + 32 and 60 - 32 <= y <= 60 + 32 for x, y in d)
assert at(b, 80, 60) == RED"
quad warp 700 550

# Other windows over the captured one (cover_shown). No compositor is installed for this: x11_over.py redirects windows as one
# does. The cover comes after it, for a window that is redirected begins with what the screen showed of it.
over() { # NAME WIDTHxHEIGHT "X Y W H of the cover, or empty" [redirect|idle named|nameless]
    name=$1; size=$2; cover=$3; shift 3; HELPERS=""
    if [ $# -gt 0 ]; then
        /usr/bin/python3 "$HERE/x11_over.py" compositor "$@" >"$FM_WORK/$name.comp" 2>&1 & HELPERS="$!"; PIDS="$PIDS $!"
        wait_line "$FM_WORK/$name.comp" ready
    fi
    if [ -n "$cover" ]; then
        /usr/bin/python3 "$HERE/x11_over.py" cover $cover >"$FM_WORK/$name.cover" 2>&1 & HELPERS="$! $HELPERS"; PIDS="$PIDS $!"
        wait_line "$FM_WORK/$name.cover" ready
    fi
    quad warp 700 550
    record "$name" window "Quad A" 50 15000 "$size" bare
    "$FM_BIN/freemix-desktop" compositor "$DISPLAY" >"$FM_WORK/$name.said" 2>&1 || true
    for p in $HELPERS; do kill "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; done
    quad warp 700 550
}
OVER="
COVER = (0xC8, 0x20, 0xC8)
def seen(name, corner, cover, said):
    r = lines(W + '/' + name + '.jsonl'); p = ppm(frames(r)[-1]['file'])
    last = [x for x in r if x['kind'] == 'state'][-1]
    word = open(W + '/' + name + '.said').read().strip()
    print('  ', name, at(p, 40, 30), at(p, 300, 200), last['state'], last['cover'], word)
    assert at(p, 40, 30) == corner and at(p, 300, 200) == YELLOW, (at(p, 40, 30), at(p, 300, 200))
    assert 'Live' in last['state'] and cover in last['cover'] and word == said, (last, word)
"
over alone 320x240 "100 80 80 60"
judge "without a compositor the cover is in the picture, and the status says so" "$OVER
seen('alone', COVER, 'Shown', 'unannounced')"
over idle 320x240 "100 80 80 60" idle named
judge "a program that only calls itself a compositor does not silence the status" "$OVER
seen('idle', COVER, 'Shown', 'announced')"
if [ "$(/usr/bin/python3 "$HERE/x11_over.py" composite)" = yes ]; then
    over apart 320x240 "100 80 80 60" redirect named
    judge "with a compositor the window alone is in the picture, and the status is silent" "$OVER
seen('apart', RED, 'Apart', 'announced')"
    over nameless 320x240 "100 80 80 60" redirect nameless
    judge "a window that is drawn apart is safe whoever did it" "$OVER
seen('nameless', RED, 'Apart', 'unannounced')"
else
    echo "NO VERDICT on a window that is drawn apart: this Xvfb has no Composite extension"
fi
quad move 0 0
quad size 800 600
over full 800x600 "" idle named
judge "a window that fills the display under a compositor is let be" "
r = lines(W + '/full.jsonl'); last = [x for x in r if x['kind'] == 'state'][-1]
print('  ', last, open(W + '/full.said').read().strip())
assert frames(r)[-1]['area_width'] == 800 and frames(r)[-1]['area_height'] == 600 and 'Apart' in last['cover'], last"
quad size 320 240
quad move 100 80

mkdir -p "$FM_WORK/resize"
"$PROBE" x11 window "Quad A" 100000 60000 "$FM_WORK/resize" 320x240 bare >"$FM_WORK/resize.jsonl" 2>"$FM_WORK/resize.err" & P=$!; PIDS="$PIDS $P"
wait_line "$FM_WORK/resize.jsonl" '"index":5,'
SHARED=$(shared_pictures)
[ "$SHARED" -ge 1 ] || fail "capture did not use MIT-SHM"
pass "MIT-SHM is used when the server has it (segments: $SHARED)"
quad size 400 200
wait_line "$FM_WORK/resize.jsonl" '"kind":"frame".*"area_width":400,"area_height":200'
quad move 300 100
sleep 1.5
quad close
CODE=0; wait "$P" || CODE=$?
exec 9>&-
judge "a resized window goes on with its new size, and a closed one ends as target gone" "
r = lines(W + '/resize.jsonl'); print('  ', [(x['ms'], x['state'], x['width'], x['height']) for x in r if x['kind'] == 'state'])
f = frames(r); sizes = []
for x in f:
    s = (x['area_width'], x['area_height'])
    if not sizes or sizes[-1] != s: sizes.append(s)
assert sizes == [(320, 240), (400, 200)], sizes
p = ppm(f[-1]['file']); print('  ', at(p, 5, 60), at(p, 314, 60), at(p, 5, 180), at(p, 314, 180), at(p, 160, 20))
assert (at(p, 5, 60), at(p, 314, 60), at(p, 5, 180), at(p, 314, 180)) == (RED, GREEN, BLUE, YELLOW) and at(p, 160, 20) == (0, 0, 0)
last = [x for x in r if x['kind'] == 'state'][-1]
assert 'TargetGone' in last['state'] and 'false' in last['state'] and $CODE == 10, (last, $CODE)"
[ -z "$(pgrep -f "x11grab.*$DISPLAY" || true)" ] || fail "a capture child is left"
pass "no capture child is left"
record gone window "Quad A" 1 5000 320x240 bare
grep -q 'DeviceError.Lost' "$FM_WORK/gone.jsonl" || fail "a closed window can be chosen"
pass "a closed window is refused as lost"

# FFmpeg cannot read this server: it waits for ever before its first picture. The feed then turns to
# freemix-desktop, which asks for each picture with GetImage. This server also wants a cookie.
XAUTHORITY="$FM_WORK/cookie"; export XAUTHORITY
/usr/bin/python3 - "$XAUTHORITY" <<'P'
import os, socket, struct, sys
f = lambda b: struct.pack('>H', len(b)) + b
open(sys.argv[1], 'wb').write(struct.pack('>H', 256) + f(socket.gethostname().encode()) + f(b'72') + f(b'MIT-MAGIC-COOKIE-1') + f(os.urandom(16)))
P
start_x 72 -extension MIT-SHM -auth "$XAUTHORITY"
record plain window "Quad A" 40 20000 320x240 bare & R=$!; PIDS="$PIDS $R"
wait_line "$FM_WORK/plain.jsonl" '"index":5,'
SHARED=$(shared_pictures)
wait "$R" || true
[ "$SHARED" = 0 ] || fail "shared memory without MIT-SHM"
judge "without MIT-SHM the plain GetImage path gives the same picture" "
r = lines(W + '/plain.jsonl'); print('  ', [(x['ms'], x['state']) for x in r if x['kind'] == 'state'])
f = frames(r); a = ppm(f[-1]['file']); b = ppm(frames(lines(W + '/window.jsonl'))[-1]['file'])
assert len(f) >= 40 and a == b"
record plaincrop display 1 1 20000 64x48 bare 228,176,64,48
quad warp 180 140
record plainwith window "Quad A" 1 20000 320x240 cursor
quad warp 700 550
judge "its crops and its pointer are the same as with FFmpeg" "
assert ppm(frames(lines(W + '/plaincrop.jsonl'))[-1]['file']) == ppm(frames(lines(W + '/crop.jsonl'))[-1]['file'])
a = ppm(frames(lines(W + '/plainwith.jsonl'))[-1]['file']); b = ppm(frames(lines(W + '/with.jsonl'))[-1]['file']); c = ppm(frames(lines(W + '/without.jsonl'))[-1]['file'])
d = differing(a, b); print('   pointer pixels', len(differing(a, c)), 'of which differ by blending', len(d))
assert set(differing(a, c)) == set(differing(b, c)) and all(abs(p - q) <= 2 for x, y in d for p, q in zip(at(a, x, y), at(b, x, y)))"
only_its_part plaincropped "and none of the plain GetImage path does"
XAUTHORITY=/nonexistent "$FM_BIN/freemix-desktop" x11 :72 root 64x48 5 bare 0,0,64,48 >"$FM_WORK/nocookie.raw" 2>"$FM_WORK/nocookie.err" && fail "no cookie was needed"
grep -q 'Permission denied' "$FM_WORK/nocookie.err" && [ ! -s "$FM_WORK/nocookie.raw" ] || { cat "$FM_WORK/nocookie.err" >&2; fail "without the cookie"; }
pass "without the server's cookie the capture is refused as not permitted"
unset XAUTHORITY

start_x 73
( sleep 3; kill "$X" ) &
record dead window "Quad A" 100000 30000 320x240 bare
judge "a server that dies ends in a typed state, not a hang" "
r = lines(W + '/dead.jsonl'); s = [x for x in r if x['kind'] == 'state']; print('  ', [(x['ms'], x['state']) for x in s])
assert frames(r) and any(k in s[-1]['state'] for k in ('Reopening', 'TargetGone', 'Failed'))"
echo "PASS x11_capture"
