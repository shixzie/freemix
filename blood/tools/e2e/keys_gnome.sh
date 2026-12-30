#!/bin/sh
# System-wide keys on Wayland (RC-004), three rounds: a real GNOME desktop without a GPU, its portal and
# its own "Add Keyboard Shortcuts" dialog, which is clicked. Keys are pressed through the compositor
# while another window is open, and the Program of a real daemon has to follow.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
. tools/e2e/portal_lib.sh
need curl python3 ps
need_binary freemix-cli
need_binary freemixd
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
KEYS="$FM_WORK/keymap.json"
HEARD="$FM_WORK/listen.log"
end_all() { ended=$?; [ "$ended" -eq 0 ] || tail -n 12 "$FM_WORK/portal.log" "$FM_WORK/xdp.log" "$FM_WORK/shell.log" >&2 || true; [ -z "$DAEMON" ] || kill -KILL "$DAEMON" 2>/dev/null || true; end_with "$ended"; }
end_with() { return_code=$1; set +e; (exit "$return_code"); stop_all; }
trap end_all EXIT INT TERM
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils gnome-shell weston xdg-desktop-portal xdg-desktop-portal-gnome python3-dbusmock python3-gi dconf-gsettings-backend gnome-control-center
start_session
export XDG_CURRENT_DESKTOP=GNOME LIBGL_ALWAYS_SOFTWARE=1 GSK_RENDERER=cairo WAYLAND_DISPLAY=wayland-7
cat >"$FM_WORK/system.conf" <<C
<busconfig><type>system</type><listen>unix:path=$XDG_RUNTIME_DIR/system</listen><auth>EXTERNAL</auth>
<policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>
C
dbus-daemon --nofork --config-file="$FM_WORK/system.conf" >"$FM_WORK/system.log" 2>&1 & PIDS="$PIDS $!"
export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/system"
until_ok 50 "system bus" test -S "$XDG_RUNTIME_DIR/system"
/usr/bin/python3 -m dbusmock --system --template logind >"$FM_WORK/logind.log" 2>&1 & PIDS="$PIDS $!"
until_ok 50 "login service" busctl --address="$DBUS_SYSTEM_BUS_ADDRESS" status org.freedesktop.login1
gsettings set org.gnome.desktop.interface enable-hot-corners false
gsettings set org.gnome.desktop.background picture-options none
gsettings set org.gnome.desktop.background color-shading-type solid
gsettings set org.gnome.desktop.background primary-color '#204060'
operator() { timeout --foreground 60 /usr/bin/python3 "$HERE/portal_gnome.py" "$FM_WORK" "$@" || fail "operator: $*"; }

desktop() {
    rm -f "$XDG_RUNTIME_DIR"/wayland-7*
    env -u WAYLAND_DISPLAY gnome-shell --headless --no-x11 --unsafe-mode --virtual-monitor "${W}x$H" --wayland-display wayland-7 >"$FM_WORK/shell.log" 2>&1 & SHELL_=$!; PIDS="$PIDS $SHELL_"
    wait_socket wayland-7; operator ready
    weston-simple-shm >"$FM_WORK/shm.log" 2>&1 & PIDS="$PIDS $!"
    /usr/libexec/xdg-desktop-portal-gnome >"$FM_WORK/portal.log" 2>&1 & BACK=$!; PIDS="$PIDS $BACK"
    until_ok 100 "portal of GNOME" busctl --address="$DBUS_SESSION_BUS_ADDRESS" status org.freedesktop.impl.portal.desktop.gnome
    /usr/libexec/xdg-desktop-portal >"$FM_WORK/xdp.log" 2>&1 & FRONT=$!; PIDS="$PIDS $FRONT"
    until_ok 100 "portal" portal_facts version
}

# The desktop keeps the keys under the name of an installed program.
export XDG_DATA_HOME="$HOME/.local/share"
mkdir -p "$XDG_DATA_HOME/applications"
printf '[Desktop Entry]\nType=Application\nName=FreeMix\nExec=true\n' >"$XDG_DATA_HOME/applications/org.freemix.FreeMix.desktop"
hand() { timeout --foreground 60 /usr/bin/python3 "$HERE/keys_gnome.py" "$FM_WORK" "$@" || { cat "$HEARD" "$FM_WORK/listen.err" >&2; fail "operator: $*"; }; }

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
    if [ "$round" -eq 1 ]; then
        listen; hand cancel; CODE=0; wait "$LISTEN" || CODE=$?
        [ "$CODE" -eq 1 ] && grep -q 'Permission denied' "$FM_WORK/listen.err" || { cat "$HEARD" "$FM_WORK/listen.err" >&2; fail "Cancel gave exit $CODE"; }
        pass "Cancel in GNOME's dialog is a refusal"
        listen; hand add
    else
        # GNOME keeps the answer for this program.
        listen; hand quiet 3
    fi
    said '^ready$' "the keys were not given"
    [ "$(grep -c '^key ' "$HEARD")" -eq 2 ] || { cat "$HEARD" >&2; fail "two keys were expected"; }
    sleep 1
    hand press 29 67; becomes 3 "a key cuts on a Wayland desktop while another window is open"
    hand press 29 56 37; becomes 2 "a second key, with two modifiers"
    hand press 67; hand press 29 66; stays 2 "near misses do nothing"
    end_listen
    hand press 29 67; stays 2 "after the end the key does nothing"
    stop_daemon TERM
    [ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly (got $STOPPED)"
    no_secrets "round $round: no token in any file"
    echo "PASS keys_gnome round $round"
    round=$((round + 1))
done
