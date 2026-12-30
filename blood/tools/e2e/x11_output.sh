#!/bin/sh
# Fullscreen display output on Linux (OR-011): the daemon's own windows on a real X server without a monitor, judged
# by the pixels of its screen. One display, then two, which xrandr makes of that one screen.
# Two checks depend on time: the cuts, and the frames of the show while the X server is gone. If one of them fails and the
# daemon's own counts of late and left-out frames explain all of it, the script goes on and ends with "NO VERDICT" and
# exit 75, no pass. Any other difference fails.
# Outside its work folder it changes the socket and the lock of its X server in /tmp, and puts it back at its end.
. tools/e2e/lib.sh
command -v Xvfb >/dev/null 2>&1 || lacks "Xvfb"
command -v xrandr >/dev/null 2>&1 || lacks "xrandr"
/usr/bin/python3 -c 'import Xlib.ext.xfixes' 2>/dev/null || lacks "python3-xlib"
need curl python3 ps ffmpeg xprop
need_binary freemixd
need_binary freemix-cli
unset WAYLAND_DISPLAY DISPLAY XAUTHORITY
export FM_BIN FM_WORK BUNDLE XDG_STATE_HOME="$FM_WORK/state"
UNJUDGED=""; PIDS=""; HTTP_PORT=0
stop_all() { code=$?; trap - EXIT INT TERM; for p in $PIDS; do kill "$p" 2>/dev/null || true; done; [ -z "$DAEMON" ] || kill -KILL "$DAEMON" 2>/dev/null || true; exit "$code"; }
trap stop_all EXIT INT TERM
make_tokens; export OPERATOR
mkdir -p "$FM_WORK/home"

NUMBER=76
while [ -e "/tmp/.X11-unix/X$NUMBER" ] || [ -e "/tmp/.X$NUMBER-lock" ]; do NUMBER=$((NUMBER + 1)); done
SEAT=":$NUMBER"
cookie() { # FILE: a new cookie for this display, as xauth would write it
    python3 - "$1" "$NUMBER" <<'P'
import os, socket, struct, sys
text = lambda b: struct.pack(">H", len(b)) + b
open(sys.argv[1], "wb").write(struct.pack(">H", 256) + b"".join(map(text, (socket.gethostname().encode(), sys.argv[2].encode(), b"MIT-MAGIC-COOKIE-1", os.urandom(16)))))
P
}
cookie "$FM_WORK/right.auth"; cookie "$FM_WORK/wrong.auth"
start_x() {
    Xvfb "$SEAT" -screen 0 1600x600x24 -nolisten tcp -noreset -auth "$FM_WORK/right.auth" >>"$FM_WORK/xvfb.log" 2>&1 & X=$!; PIDS="$PIDS $X"
    n=0; until x xrandr >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 100 ] || { cat "$FM_WORK/xvfb.log" >&2; fail "Xvfb did not start"; }; sleep 0.1; done
}
x() { DISPLAY="$SEAT" XAUTHORITY="$FM_WORK/right.auth" "$@"; }
see() { HTTP_PORT="$HTTP_PORT" CONTROL="${CONTROL:-}" VIEWER="$VIEWER" x /usr/bin/python3 tools/e2e/x11_output.py "$@"; }
two_monitors() { x xrandr --setmonitor LEFT 800/200x600/150+0+0 screen; right_monitor; }
right_monitor() { x xrandr --setmonitor RIGHT 800/200x600/150+800+0 none; }

launch() { # ARGS...: with the DISPLAY and XAUTHORITY of the caller
    HOME="$FM_WORK/home" FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" \
        "$FM_BIN/freemixd" serve "$BUNDLE" --native-media --port "$HTTP_PORT" --control-listen "$CONTROL" "$@" >"$LOG" 2>&1 & DAEMON=$!
}
ready() {
    n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        case "$(ps -o stat= -p "$DAEMON" 2>/dev/null || true)" in ''|Z*) fail "the daemon ended before it was ready" ;; esac
        n=$((n + 1)); [ $n -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
ends() { stop_daemon TERM; [ "$STOPPED" -eq 0 ] || fail "$1: the daemon stops with exit 0 (got $STOPPED)"; }
serve() { pick_ports; launch "$@"; ready; }
seated() { export DISPLAY="$SEAT" XAUTHORITY="$FM_WORK/right.auth"; serve "$@"; unset DISPLAY XAUTHORITY; }
refused() { # WHAT WORDS: the launch must end by itself and say why
    pick_ports; launch --display-output display=index:0,source=program
    n=0; while :; do case "$(ps -o stat= -p "$DAEMON" 2>/dev/null || true)" in ''|Z*) break ;; esac; n=$((n + 1)); [ $n -lt 150 ] || fail "$1: the daemon goes on"; sleep 0.1; done
    CODE=0; wait "$DAEMON" || CODE=$?; DAEMON=""
    [ "$CODE" -ne 0 ] && grep -q "$2" "$LOG" || fail "$1: exit $CODE without the reason"
    echo "   $(grep 'no display output' "$LOG")"
}
KEY=0
bus() { KEY=$((KEY + 1)); [ "$(api "$OPERATOR" POST "/api/switch/$1" "{${2:+\"input\":$2,}\"idempotency_key\":\"x11-output-$KEY\"}")" = 200 ] || fail "$1 $2: $(cat "$FM_WORK/body")"; }
shows() { see wait "$2" $3 || fail "$1"; }
display_is() { # SLOT EXPRESSION over r, its row in the status
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && python3 -c "
import json, sys; r = next(x for x in json.load(open('$FM_WORK/body'))['displays'] if x['slot'] == $1); sys.exit(not ($2))"; }
until_display() { n=0; until display_is "$2" "$3"; do n=$((n + 1)); [ $n -lt 100 ] || { cut -c1-900 "$FM_WORK/body" >&2; fail "$1"; }; sleep 0.1; done; }
frame() { [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] || fail "no status"; field "$FM_WORK/body" 'd["frame"]'; }

start_x
echo "VERSIONS xvfb $(dpkg-query -W -f='${Version}' xvfb 2>/dev/null || echo unknown), $(x xrandr --version | tail -1)"
see keep "$FM_WORK/bare"

# ---- Why there is no display output.
refused "without DISPLAY" "DISPLAY is not set"
DISPLAY=:99999; export DISPLAY; refused "no server" "no X11 server answers"
DISPLAY="$SEAT" XAUTHORITY="$FM_WORK/wrong.auth"; export XAUTHORITY; refused "a wrong cookie" "does not admit this user"
unset DISPLAY XAUTHORITY
pass "without DISPLAY, without a server and without permission the daemon refuses and says why"
serve --display-presenter-if-available
logged "DISPLAY is not set" && logged "outputs waiting" || fail "the outputs that wait are not explained"
ends "--display-presenter-if-available"
pass "--display-presenter-if-available goes on without a display"
callers() { grep -c "/tmp/.X11-unix/X$NUMBER\$" /proc/net/unix || true; }
BEFORE=$(callers)
seated; sleep 1
[ "$(callers)" = "$BEFORE" ] || fail "a daemon without display options is connected to the X server"
ends "without display options"
pass "a daemon without display options does not touch the X server"

# ---- One display.
seated --display-output display=index:0,source=program
# A new show has input 1 on Program and 2 on Preview, and refuses to put on Preview what is there (409).
bus cut; bus preview 3
shows "Program does not fill the display" 10 one:2
see cursor 800 300 none || fail "a pointer lies over the output"
display_is 1 "r['state'] == 'active' and r['health'] == 'Live' and r['mode'].startswith('1600x600')" || { cat "$FM_WORK/body" >&2; fail "the status of the output"; }
pass "one display: Program from edge to edge with black at the sides, no pointer"
ends "one display"
shows "the desktop is not as it was" 5 bare
see cursor 800 300 seen || fail "this script cannot see a pointer"
pass "one display: the desktop and its pointer are back after the show"

# ---- The mode of the display: Xvfb takes a smaller one.
x xrandr --newmode fm50 36 1024 1040 1100 1200 576 577 580 600 && x xrandr --addmode screen fm50 || fail "Xvfb does not take another mode"
mode_now() { x xrandr | awk '/\*/ { print $1; exit }'; }
turned() { n=0; until [ "$(mode_now)" = "$2" ]; do n=$((n + 1)); [ $n -lt 50 ] || fail "$1: the display has $(mode_now)"; sleep 0.1; done; }
# 800x450 at 25 Hz: what another show wants.
x xrandr --newmode fm25 12.5 800 816 880 1000 450 451 455 500 && x xrandr --addmode screen fm25 || fail "Xvfb does not take a second mode"
noted() { x xprop -root | grep -q "^_FREEMIX_MODE:"; }
OWN=$(mode_now)
[ -n "$OWN" ] && [ "$OWN" != fm50 ] || fail "the mode of the bare screen"
rm -rf "$BUNDLE"
seated --display-output display=index:0,source=program,mode=1024x576@50
until_display "the mode of the output" 1 "r['mode'] == '1024x576@50000' and r['mode_note'] == 'set' and r['mode_before'].startswith('1600x600@') and not r['mode_fallback']"
turned "the output has its mode" fm50
noted || fail "the display's own mode is not written down on the server"
bus preview 2; bus cut; bus preview 3
shows "Program does not fill the smaller mode" 10 small:2
grep -q "mode set to 1024x576 at 50 Hz, was 1600x600" "$LOG" || fail "the old mode is not in the log"
FREEMIX_CONTROL_TOKEN="$VIEWER" "$FM_BIN/freemix-cli" remote "$CONTROL" display list >"$FM_WORK/list" || fail "display list"
grep -q "Display mode set by FreeMix: 1024x576 at 50 Hz (was 1600x600" "$FM_WORK/list" || { cat "$FM_WORK/list" >&2; fail "the command line does not say who set the mode"; }
ends "an exact mode"
turned "after the show" "$OWN"
shows "the desktop is not as it was after a mode" 5 bare
! noted || fail "the note outlives the mode"
pass "an exact mode is set for the show, the row and the log name the old one, and it comes back"
seated --display-output display=index:0,source=program,mode=1024x576@50
turned "the second show" fm50
x xrandr --output screen --mode "$OWN" || fail "the desktop cannot change the mode"
until_display "a mode that the desktop changed" 1 "r['mode_note'] == 'changed' and r['mode_fallback']"
sleep 3; [ "$(mode_now)" = "$OWN" ] || fail "the daemon fights over the mode"
ends "a changed mode"
turned "a changed mode after the show" "$OWN"
pass "a mode that the desktop changes during the show stays, and the row says so"
for next in 1024x576@50 800x450@25; do
    seated --display-output display=index:0,source=program,mode=1024x576@50
    turned "the show that crashes" fm50
    kill -KILL "$DAEMON"; wait "$DAEMON" 2>/dev/null || true; DAEMON=""
    [ "$(mode_now)" = fm50 ] && noted || fail "a killed daemon leaves its mode and the note"
    seated --display-output display=index:0,source=program,mode=$next
    until_display "after a crash, $next" 1 "r['mode'] == '${next}000' and r['mode_note'] == 'set' and r['mode_before'].startswith('1600x600@') and r['mode_left'] == '1024x576@50000' and not r['mode_fallback']"
    ends "the show after a crash, $next"
    turned "the show after a crash, $next" "$OWN"
    ! noted || fail "the note outlives the mode after a crash"
done
pass "after a crash the next show names the display's own mode, whatever it wants itself, and gives it back"
for wish in "--display-output display=index:0,source=program" --display-presenter; do
    seated --display-output display=index:0,source=program,mode=1024x576@50
    turned "the show that crashes" fm50
    kill -KILL "$DAEMON"; wait "$DAEMON" 2>/dev/null || true; DAEMON=""
    seated $wish
    turned "after a crash, $wish" "$OWN"
    grep -q "given back 1600x600; a show that ended without giving it back had left 1024x576 at 50 Hz" "$LOG" || fail "after a crash, $wish: the log does not say what was given back"
    [ "$wish" = --display-presenter ] || until_display "after a crash, $wish" 1 "r['mode'].startswith('1600x600@') and r['mode_note'] == 'returned' and r['mode_left'] == '1024x576@50000' and not r['mode_fallback']"
    n=0; while noted; do n=$((n + 1)); [ $n -lt 50 ] || fail "after a crash, $wish: the note stays"; sleep 0.1; done
    ends "after a crash, $wish"
    turned "after a crash and a show, $wish" "$OWN"
done
pass "after a crash a start gives the display its own mode back, though no output wants a mode there"

# ---- Two displays.
two_monitors
rm -rf "$BUNDLE"
seated --display-output display=id:x11:LEFT,source=program --display-output display=id:x11:RIGHT,source=preview,scaling=stretch
sleep 2
[ "$(api "$VIEWER" GET /api/monitor/program)" = 200 ] || fail "no Program picture"
ffmpeg -v error -y -i "$FM_WORK/body" -vf scale=800:450,format=rgb24 -f rawvideo "$FM_WORK/program.rgb" || fail "a Program picture that cannot be read"
see program "$FM_WORK/program.rgb" || fail "colour bars differ from Program"
pass "two displays: the colour bars on the screen are those of Program"
bus cut; bus preview 3
shows "two pictures" 10 "left:2 right:3"
see cursor 400 300 none || fail "a pointer lies over the left output"
see cursor 1200 300 none || fail "a pointer lies over the right output"
pass "two displays: Program on the left one, Preview stretched over the right one, no pointer on either"
CODE=0; see cuts 20 || CODE=$?
case $CODE in
    0) pass "two displays: 20 cuts reach both screens" ;;
    75) UNJUDGED="the cuts were slow, by no more than the time by which the show was behind" ;;
    *) fail "the screen does not follow the cuts" ;;
esac

see escape; sleep 1
kill -0 "$DAEMON" 2>/dev/null || fail "Escape or a click ended the daemon"
shows "the picture after Escape" 2 "left:2 right:3"
pass "Escape and a click over an output do nothing"

BESIDE=$(see window 2)
CHANGES=$(grep -c "FREEMIXD_DISPLAY_OUTPUT	" "$LOG" || true)
see close destroy || fail "close a window"
shows "the output whose window was closed" 2 "left:2 right:3"
[ "$(see window 2)" = "$BESIDE" ] && [ "$(see window 1)" != "$BESIDE" ] || fail "the window of the other output was opened anew"
logged "another program closed the window of display output 1; it opens again" || fail "the closed window is not in the log"
[ "$(grep -c "FREEMIXD_DISPLAY_OUTPUT	" "$LOG" || true)" = "$CHANGES" ] || fail "a closed window changed the state of an output"
pass "one output's window is closed by another program: it opens again, the other output keeps its own, and the log says so"
see close kill || fail "end the connection"
sleep 0.3
shows "both outputs after their connection was ended" 2 "left:2 right:3"
logged "lost: the X11 server ended the connection" || fail "the ended connection is not in the log"
[ "$(grep -c "FREEMIXD_DISPLAY_OUTPUT	" "$LOG" || true)" = "$CHANGES" ] || fail "the outputs were given up before the server was dialled again"
kill -0 "$DAEMON" 2>/dev/null || fail "a closed window ended the daemon"
pass "the connection of the outputs is ended by another program: both are back within two seconds"

mkfifo "$FM_WORK/quad.in"
x /usr/bin/python3 tools/e2e/x11_window.py 300 200 320 240 "Pop-up" <"$FM_WORK/quad.in" >"$FM_WORK/quad.out" 2>"$FM_WORK/quad.err" & PIDS="$PIDS $!"
exec 9>"$FM_WORK/quad.in"
n=0; until grep -q ready "$FM_WORK/quad.out"; do n=$((n + 1)); [ $n -lt 100 ] || fail "the other window did not open"; sleep 0.1; done
shows "another window stays on the output" 3 "left:2 right:3"
echo close >&9; exec 9>&-
pass "a window that another program opens over an output is covered again"

round=1
while [ $round -le 5 ]; do
    x xrandr --delmonitor RIGHT
    until_display "round $round: the lost display is not reported" 2 "r['state'] == 'display-absent'"
    display_is 1 "r['health'] == 'Live'" || fail "round $round: the other display"
    right_monitor
    shows "round $round: the display that came back" 5 "left:2 right:3"
    round=$((round + 1))
done
pass "a display that goes and comes back, 5 times: reported, and its picture is there again within 5 seconds"

counts() { # SKIPPED and LATE: frames that the show has left out, and has begun too late, so far
    BOTH=$(see behind) || fail "stats"
    SKIPPED=${BOTH% *}; LATE=${BOTH#* }
}
# The loss of the server may cost the show nothing: as many frames and no more left out than in the 3 seconds before.
counts; S0=$SKIPPED; L0=$LATE; BEFORE=$(frame); sleep 3; FROM=$(frame); counts; S1=$SKIPPED; L1=$LATE
kill -KILL "$X"
AGAIN=$(frame); sleep 3; TO=$(frame); counts
CALM=$((S1 - S0)); LOSS=$((SKIPPED - S1)); SHORT=$((FROM - BEFORE - TO + AGAIN))
CALM_BEHIND=$((CALM + L1 - L0)); LOSS_BEHIND=$((LOSS + LATE - L1))
echo "   3 seconds before the loss: $((FROM - BEFORE)) frames, $CALM left out, $((L1 - L0)) late; after it: $((TO - AGAIN)) frames, $LOSS left out, $((LATE - L1)) late"
if [ "$LOSS" -gt "$CALM" ] || [ "$SHORT" -gt 3 ]; then
    # The loss itself could be why the show was behind after it. So only what the machine cost the show before the loss
    # excuses as much again after it, and it must cover the missing frames too.
    [ "$CALM_BEHIND" -gt 0 ] && [ "$LOSS_BEHIND" -le $((2 * CALM_BEHIND)) ] && [ "$SHORT" -le $((3 + LOSS_BEHIND)) ] ||
        fail "the show left out frames or became slower because the X server was gone"
    UNJUDGED="${UNJUDGED:+$UNJUDGED; }the show was behind before the X server was killed as well as after it"
fi
logged "the display outputs are lost: " || fail "the reason of the loss is not in the log"
until_display "the lost server is not reported" 1 "r['state'] != 'active'"
rm -f "/tmp/.X$NUMBER-lock" "/tmp/.X11-unix/X$NUMBER"
start_x; two_monitors
shows "the pictures on the new server" 10 "left:2 right:3"
pass "the X server is killed and starts anew: the show goes on, and both pictures come back"
grep -E "blood trap|panic" "$LOG" && fail "a trap in the log"
ends "two displays"
shows "the desktop is not as it was" 5 bare
no_secrets "no token reached a file"
[ -z "$UNJUDGED" ] || { echo "NO VERDICT: $UNJUDGED"; exit 75; }
echo "PASS x11_output"
