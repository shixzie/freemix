#!/bin/sh
# System-wide keys on KDE's Wayland desktop (RC-004), three rounds: a real KWin without a GPU, its own key service and KDE's portal.
# Keys are pressed through KWin while another program's window is open, and the Program of a real daemon has to follow.
# Plasma 6.3 opens no question for new keys (it grants them and offers its settings page), so there is nothing to refuse here.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
. tools/e2e/portal_lib.sh
need curl python3 ps
need_binary freemix-cli
need_binary freemixd
need_binary freemix-desktop
[ -s tools/e2e/keys_kde.py ] || fail "tools/e2e/keys_kde.py is missing"
PATH="$FM_BIN:$PATH"; export PATH
KEYS="$FM_WORK/keymap.json"
HEARD="$FM_WORK/listen.log"
end_with() { return_code=$1; set +e; (exit "$return_code"); stop_all; }
end_all() { ended=$?; [ "$ended" -eq 0 ] || tail -n 12 "$FM_WORK/portal.log" "$FM_WORK/xdp.log" "$FM_WORK/shell.log" >&2 || true; [ -z "$DAEMON" ] || kill -KILL "$DAEMON" 2>/dev/null || true; end_with "$ended"; }
trap end_all EXIT INT TERM
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils kwin-wayland kglobalacceld xdg-desktop-portal xdg-desktop-portal-kde weston
start_session
export XDG_CURRENT_DESKTOP=KDE KDE_FULL_SESSION=true KDE_SESSION_VERSION=6 LIBGL_ALWAYS_SOFTWARE=1 QT_QUICK_BACKEND=software WAYLAND_DISPLAY=wayland-7
hand() { timeout --foreground 60 /usr/bin/python3 "$HERE/keys_kde.py" "$@" || { cat "$HEARD" "$FM_WORK/listen.err" >&2; fail "operator: $*"; }; }

desktop() {
    # Only this lets keys_kde.py type: no program may press keys in KWin otherwise.
    env -u WAYLAND_DISPLAY KWIN_WAYLAND_NO_PERMISSION_CHECKS=1 kwin_wayland --virtual --width "$W" --height "$H" --no-lockscreen --socket wayland-7 >"$FM_WORK/shell.log" 2>&1 & PIDS="$PIDS $!"
    wait_socket wayland-7
    weston-simple-shm >"$FM_WORK/shm.log" 2>&1 & PIDS="$PIDS $!"
    BACK=$(ls /usr/libexec/xdg-desktop-portal-kde /usr/lib/*/libexec/xdg-desktop-portal-kde 2>/dev/null | head -1)
    [ -n "$BACK" ] || fail "KDE's portal is not where it is expected"
    QT_QPA_PLATFORM=wayland "$BACK" >"$FM_WORK/portal.log" 2>&1 & PIDS="$PIDS $!"
    until_ok 100 "portal of KDE" busctl --address="$DBUS_SESSION_BUS_ADDRESS" status org.freedesktop.impl.portal.desktop.kde
    # KWin has asked the bus for a portal already, before there was one of KDE: this one takes its place.
    /usr/libexec/xdg-desktop-portal -r >"$FM_WORK/xdp.log" 2>&1 & PIDS="$PIDS $!"
    until_ok 100 "portal" portal_facts version
}
export XDG_DATA_HOME="$HOME/.local/share"
mkdir -p "$XDG_DATA_HOME/applications"
printf '[Desktop Entry]\nType=Application\nName=FreeMix\nExec=true\n' >"$XDG_DATA_HOME/applications/org.freemix.FreeMix.desktop"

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
    FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" keymap "$KEYS" listen --portal --control "$CONTROL" >"$HEARD" 2>"$FM_WORK/listen.err" </dev/null & LISTEN=$!; PIDS="$PIDS $LISTEN"
}
end_listen() { kill "$LISTEN" 2>/dev/null || true; wait "$LISTEN" 2>/dev/null || true; n=0; while pgrep -f 'freemix-desktop keys' >/dev/null; do n=$((n + 1)); [ $n -lt 50 ] || fail "the helper outlives the command"; sleep 0.1; done; }

# Linux key codes: 29 Ctrl, 56 Alt, 67 F9, 37 K, 66 F8.
desktop
round=1
while [ "$round" -le 3 ]; do
    rm -rf "$BUNDLE" "$KEYS"; pick_ports; make_tokens; start_daemon
    keys set Primary+F9 "take 3" page=system "name=Take three $round"
    keys set Primary+Alt+K "take 2" page=system "name=Take two $round"
    listen
    said '^ready$' "the keys were not given"
    [ "$(grep -c '^key ' "$HEARD")" -eq 2 ] || { cat "$HEARD" >&2; fail "two keys were expected"; }
    sleep 1
    hand press 29 67; becomes 3 "a key cuts on KDE's Wayland desktop while another window is open"
    hand press 29 56 37; becomes 2 "a second key, with two modifiers"
    hand press 67; hand press 29 66; stays 2 "near misses do nothing"
    end_listen
    hand press 29 67; stays 2 "after the end the key does nothing"
    stop_daemon TERM
    [ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly (got $STOPPED)"
    no_secrets "round $round: no token in any file"
    pass "keys_kde round $round"
    round=$((round + 1))
done
