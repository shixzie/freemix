#!/bin/sh
# System-wide keys on X11 (RC-004), three rounds: a real X server, xdotool pressing keys
# while an xterm has the focus, and a real daemon whose Program has to follow.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemix-cli
need_binary freemixd
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
KEYS="$FM_WORK/keymap.json"
HEARD="$FM_WORK/listen.log"
PIDS=""
stop_all() { code=$?; trap - EXIT INT TERM; for p in $PIDS; do kill "$p" 2>/dev/null || true; done; [ -z "$DAEMON" ] || kill -KILL "$DAEMON" 2>/dev/null || true; exit "$code"; }
trap stop_all EXIT INT TERM

export DEBIAN_FRONTEND=noninteractive
if ! command -v Xvfb >/dev/null || ! command -v openbox >/dev/null || ! command -v xdotool >/dev/null || ! command -v xterm >/dev/null || ! command -v setxkbmap >/dev/null; then
    apt-get -o DPkg::Lock::Timeout=180 update -qq >"$FM_WORK/apt.log" 2>&1 || true
    apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends xvfb xterm x11-utils x11-xkb-utils xkb-data openbox xdotool xfonts-base >>"$FM_WORK/apt.log" 2>&1 ||
        { tail -n 5 "$FM_WORK/apt.log" >&2; fail "the X11 packages could not be installed"; }
fi
need Xvfb xterm xprop openbox xdotool setxkbmap
echo "VERSIONS xvfb $(dpkg-query -W -f='${Version}' xvfb), xdotool $(dpkg-query -W -f='${Version}' xdotool), openbox $(dpkg-query -W -f='${Version}' openbox)"
unset WAYLAND_DISPLAY

keys() { "$FM_BIN/freemix-cli" keymap "$KEYS" "$@" >"$FM_WORK/out.txt" 2>"$FM_WORK/err.txt" </dev/null || { cat "$FM_WORK/err.txt" >&2; fail "keymap $*"; }; }
program() {
    FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" agent call show.get '{}' --control "$CONTROL" >"$FM_WORK/show.json" 2>"$FM_WORK/err.txt" </dev/null || { cat "$FM_WORK/err.txt" >&2; fail "show.get"; }
    field "$FM_WORK/show.json" 'd["desiredProgram"]'
}
becomes() { # INPUT WHAT
    n=0
    until [ "$(program)" = "$1" ]; do n=$((n + 1)); [ $n -lt 40 ] || { cat "$HEARD" >&2; fail "$2: Program is $(program), not $1"; }; sleep 0.1; done
    pass "round $round: $2"
}
stays() { sleep 0.7; [ "$(program)" = "$1" ] || { cat "$HEARD" >&2; fail "$2: Program is $(program), not $1"; }; pass "round $round: $2"; }
said() { # PATTERN WHAT
    n=0
    until grep -q "$1" "$HEARD"; do n=$((n + 1)); [ $n -lt 100 ] || { cat "$HEARD" "$FM_WORK/listen.err" >&2; fail "$2"; }; sleep 0.1; done
}
listen() {
    : >"$HEARD"
    FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" keymap "$KEYS" listen --control "$CONTROL" >"$HEARD" 2>"$FM_WORK/listen.err" </dev/null & LISTEN=$!; PIDS="$PIDS $LISTEN"
}

Xvfb :73 -screen 0 800x600x24 -nolisten tcp >"$FM_WORK/xvfb.log" 2>&1 & X=$!; PIDS="$PIDS $X"
DISPLAY=:73; export DISPLAY
n=0; until xprop -root >/dev/null 2>&1; do n=$((n + 1)); [ $n -lt 100 ] || fail "Xvfb did not start"; sleep 0.1; done
setxkbmap us
openbox >"$FM_WORK/openbox.log" 2>&1 & PIDS="$PIDS $!"
n=0; until xprop -root _NET_CLIENT_LIST | grep -q '#'; do n=$((n + 1)); [ $n -lt 100 ] || fail "no window manager"; sleep 0.1; done
# The other program: whatever it is given to read ends up in a file.
xterm -T Other -e sh -c "cat >'$FM_WORK/typed.txt'" & PIDS="$PIDS $!"
OTHER=$(xdotool search --sync --onlyvisible --name '^Other$' | head -1)
[ -n "$OTHER" ] || fail "the other program did not open"

round=1
while [ "$round" -le 3 ]; do
    rm -rf "$BUNDLE" "$KEYS"; pick_ports; make_tokens; start_daemon
    xdotool windowactivate --sync "$OTHER"
    keys set Primary+F9 "take 3" page=system
    keys set Primary+Alt+K "take 2" page=system
    keys set Primary+F8 "take 4"
    listen
    said '^ready$' "the keys are not taken"
    [ "$(grep -c '^key ' "$HEARD")" -eq 2 ] || { cat "$HEARD" >&2; fail "two keys were expected"; }
    [ "$(xdotool getwindowfocus)" = "$OTHER" ] || [ "$(xdotool getactivewindow)" = "$OTHER" ] || fail "the other program lost the focus"
    n=0; until xdotool key --clearmodifiers ctrl+F9 && sleep 0.2 && ! tail -1 "$HEARD" | grep -q 'no connection'; do n=$((n + 1)); [ $n -lt 50 ] || fail "no connection"; done
    becomes 3 "a key cuts while another program has the focus"
    xdotool key ctrl+alt+k
    becomes 2 "a second key, with two modifiers"
    xdotool key Num_Lock; xdotool key ctrl+F9
    becomes 3 "Num Lock changes nothing"
    xdotool key Num_Lock; xdotool key Caps_Lock; xdotool key ctrl+alt+k
    becomes 2 "Caps Lock changes nothing"
    xdotool key Caps_Lock; xdotool key ctrl+F8; xdotool key F9; xdotool key ctrl+shift+F9
    stays 2 "a key of Studio's own window, and near misses, do nothing"
    before=$(grep -c '^press' "$HEARD")
    xdotool keydown ctrl; xdotool keydown F9; sleep 1.2; xdotool keyup F9; xdotool keyup ctrl
    becomes 3 "a held key cuts"
    [ "$(grep -c '^press' "$HEARD")" -eq $((before + 1)) ] || { cat "$HEARD" >&2; fail "a held key fires once"; }
    pass "round $round: and only once in 1.2 s"

    # Another program asks for the same keys: the server refuses it, and it is told.
    CODE=0; timeout 5 "$FM_BIN/freemix-desktop" keys x11 :73 Ctrl+F9 Ctrl+F7 >"$FM_WORK/second.txt" 2>&1 || CODE=$?
    grep -q '^taken 0$' "$FM_WORK/second.txt" && grep -q '^granted 1$' "$FM_WORK/second.txt" || { cat "$FM_WORK/second.txt" >&2; fail "a taken key is told"; }
    pass "round $round: a key that another program has is told as taken"

    keys remove Primary+F9 page=system
    keys set Primary+F7 "take 1" page=system
    said 'key Ctrl+F7' "a changed file is not followed"
    sleep 0.3
    xdotool key ctrl+F9; stays 3 "a removed key is given back"
    xdotool key ctrl+F7; becomes 1 "a new key of the file works at once"

    setxkbmap de; sleep 1
    xdotool key ctrl+alt+k; becomes 2 "the keys survive another keyboard layout"
    setxkbmap us; sleep 1

    grep -q '[kK]' "$FM_WORK/typed.txt" && fail "a taken key reached the other program"
    kill "$LISTEN"; wait "$LISTEN" 2>/dev/null || true
    n=0; while pgrep -f 'freemix-desktop keys' >/dev/null; do n=$((n + 1)); [ $n -lt 50 ] || fail "the helper outlives the command"; sleep 0.1; done
    CODE=0; timeout 2 "$FM_BIN/freemix-desktop" keys x11 :73 Ctrl+F7 >"$FM_WORK/after.txt" 2>&1 || CODE=$?
    grep -q '^granted 0$' "$FM_WORK/after.txt" || { cat "$FM_WORK/after.txt" >&2; fail "the keys are given back"; }
    pass "round $round: the end gives every key back and leaves no process"

    listen_code=0; FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" keymap "$KEYS" listen --display :99 --control "$CONTROL" >"$FM_WORK/none.txt" 2>&1 </dev/null || listen_code=$?
    [ "$listen_code" -eq 1 ] && grep -q 'gives no system-wide keys' "$FM_WORK/none.txt" || { cat "$FM_WORK/none.txt" >&2; fail "no X server is an answer"; }
    stop_daemon TERM
    [ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly (got $STOPPED)"
    no_secrets "round $round: no token in any file"
    echo "PASS keys_x11 round $round"
    round=$((round + 1))
done
