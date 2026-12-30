#!/bin/sh
# Screen sharing on a real GNOME desktop (IN-011): GNOME Shell without a GPU, xdg-desktop-portal and
# xdg-desktop-portal-gnome, all as Debian ships them. The share dialog is GNOME's own and is clicked.
# There is no login manager here, so python-dbusmock answers for logind on a private system bus.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
. tools/e2e/portal_lib.sh
install_desktop curl dbus pipewire pipewire-pulse wireplumber pulseaudio-utils gnome-shell weston xdg-desktop-portal xdg-desktop-portal-gnome python3-dbusmock python3-gi dconf-gsettings-backend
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
# systemd ends the portal and its backend together with the graphical session. Without it the front would
# start a backend that belongs to no desktop and keeps the name.
end_portals() { stop "$FRONT"; stop "$BACK"; end_own "$FM_WORK" xdg-desktop-portal xdg-desktop-portal-gnome; }
# choose ANSWER SECONDS NAME CURSOR SLOT: a capture whose dialog the operator answers
choose() {
    timeout --foreground "$2" "$DESK" screen portal "$5" "${W}x$H" 30 "$4" >"$FM_WORK/$3.raw" 2>"$FM_WORK/$3.err" & C=$!; PIDS="$PIDS $C"
    operator "$1"; CODE=0; wait "$C" || CODE=$?
}
desktop
echo "   portal version $(portal_facts version), sources $(portal_facts AvailableSourceTypes) (1 screens, 2 windows, 4 virtual), pointer modes $(portal_facts AvailableCursorModes) (1 hidden, 2 drawn, 4 apart)"
echo "   buffers: shared memory; no DMA-BUF, because this kernel has no DRM device and no udmabuf"

choose display 12 first bare 1
[ -s "$FM_WORK/first.raw" ] || { cat "$FM_WORK/first.err" >&2; tail -n 5 "$FM_WORK/portal.log" >&2; fail "no picture (exit $CODE)"; }
judge "the display that was clicked in GNOME's dialog arrives, and moves" "$(seen first)
assert len(f) > 60 and len(set(f)) > 20 and common(f[-1]) == bytes((32, 64, 96, 255))"
[ -s "$(TOKEN 1)" ] && [ "$(stat -c %a "$(TOKEN 1)")" = 600 ] || fail "no permission kept"
cp "$(TOKEN 1)" "$FM_WORK/old"

operator quiet 5 & Q=$!
show 4 second bare
wait "$Q" || fail "the second start opened a dialog"
judge "the second start shows it without a dialog" "$(seen second)
assert len(set(f)) > 20"
[ -s "$(TOKEN 1)" ] || fail "the permission is gone after its second use"
echo "   its token was $(cmp -s "$(TOKEN 1)" "$FM_WORK/old" && echo kept || echo replaced)"

/usr/bin/python3 "$HERE/portal_gnome.py" "$FM_WORK" park 200 150 >"$FM_WORK/park.log" 2>&1 & POINTER=$!; PIDS="$PIDS $POINTER"
until_ok 100 "pointer" grep -q parked "$FM_WORK/park.log"
show 3 bare bare; show 3 drawn cursor
judge "the pointer is in the picture only when asked for" "
a = frames(W + '/bare.raw', $W, $H)[-1]; b = frames(W + '/drawn.raw', $W, $H)[-1]
n = [sum(pixel(p, $W, x, y) != (32, 64, 96, 255) for y in range(130, 220) for x in range(180, 270)) for p in (a, b)]; print('   changed pixels', n)
assert n[0] == 0 and n[1] > 50"
kill "$POINTER"

choose window 12 window bare 2
judge "a window is shown alone, fitted into the canvas" "$(seen window)
x = f[-1]; at = [pixel(x, $W, u, v) for u, v in ((5, 5), ($W - 5, $H // 2), ($W // 2, $H // 2))]; print('  ', at)
assert len(set(f)) > 20 and at[0][:3] == at[1][:3] == (0, 0, 0) and at[2][:3] not in ((0, 0, 0), (32, 64, 96))
assert not any(x[i:i + 3] == bytes((32, 64, 96)) for i in range(0, len(x), 4))"

choose cancel 12 no bare 3
[ "$CODE" = 4 ] && [ ! -s "$FM_WORK/no.raw" ] && [ ! -e "$(TOKEN 3)" ] || { cat "$FM_WORK/no.err" >&2; fail "Cancel gave exit $CODE"; }
pass "Cancel is a refusal"

"$DESK" screen portal 1 "${W}x$H" 30 bare >"$FM_WORK/cut.raw" 2>"$FM_WORK/cut.err" & S=$!; PIDS="$PIDS $S"
sleep 3; [ -s "$FM_WORK/cut.raw" ] || fail "no picture before the end of the desktop"
stop "$SHELL_"; CODE=0; wait "$S" || CODE=$?
[ "$CODE" = 9 ] || { cat "$FM_WORK/cut.err" >&2; "$DESK" --version >&2 || true; portals_now || true; fail "the end of the desktop gave exit $CODE"; }
end_portals; desktop
operator quiet 5 & Q=$!
show 5 again bare
wait "$Q" || fail "the restarted desktop asked again"
judge "after the desktop's restart it is on show again without a dialog" "$(seen again)
assert len(set(f)) > 20 and common(f[-1]) == bytes((32, 64, 96, 255))"

rm -f "$(TOKEN 1)"; daemon_bundle
daemon_record chosen; operator display; sleep 6; daemon_end chosen
judge "the daemon's own request opens the dialog once, and Program is recorded with the display moving in it" "$(program chosen)$MOVES"
[ -s "$(TOKEN 1)" ] || fail "the daemon kept no permission"
operator quiet 30 & Q=$!
daemon_record show; sleep 8
stop "$SHELL_"; end_portals; sleep 2; desktop; sleep 12; daemon_end show
judge "a restarted daemon needs no dialog and brings the display back after the desktop's restart" "$(program show)
first = on.index(True); gap = on.index(False, first); back = on.index(True, gap); print('   on show after', first / 10, 's, gone for', (back - gap) / 10, 's')
assert first < 50 and gap - first > 30 and all(on[back + 5:])$MOVES"
echo "PASS portal_gnome"
