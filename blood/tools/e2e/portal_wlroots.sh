#!/bin/sh
# Screen sharing on a real wlroots desktop (IN-011): sway without a GPU, xdg-desktop-portal and
# xdg-desktop-portal-wlr, all as Debian forky ships them, and a Wayland client that draws without end.
# Trixie's 0.7.1 of that portal always demands a DMA-BUF format, which takes a GPU.
. tools/e2e/forky_root.sh
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
. tools/e2e/portal_lib.sh
install_desktop procps python3 curl ffmpeg systemd dbus pipewire pipewire-pulse wireplumber pulseaudio-utils sway swaybg grim weston xdg-desktop-portal xdg-desktop-portal-wlr adwaita-icon-theme
start_session
export XDG_CURRENT_DESKTOP=sway WLR_BACKENDS=headless WLR_LIBINPUT_NO_DEVICES=1 WLR_RENDERER=pixman XCURSOR_THEME=Adwaita XCURSOR_SIZE=48
mkdir -p "$XDG_CONFIG_HOME/sway" "$XDG_CONFIG_HOME/xdg-desktop-portal" "$XDG_CONFIG_HOME/xdg-desktop-portal-wlr"
cat >"$XDG_CONFIG_HOME/sway/config" <<C
output HEADLESS-1 mode ${W}x${H}@30Hz bg #204060 solid_color
default_border none
for_window [app_id=".*"] floating enable, move position 600 300
C
printf '[preferred]\ndefault=wlr\n' >"$XDG_CONFIG_HOME/xdg-desktop-portal/portals.conf"
# The operator: writes down each question and answers with what is in the file `answer`.
cat >"$FM_WORK/choose" <<C
#!/bin/sh
echo asked >>"$FM_WORK/asked"; cat "$FM_WORK/answer"
C
chmod 700 "$FM_WORK/choose"; echo "Monitor: HEADLESS-1" >"$FM_WORK/answer"; : >"$FM_WORK/asked"
printf '[screencast]\nchooser_type=simple\nchooser_cmd=%s\nmax_fps=30\n' "$FM_WORK/choose" >"$XDG_CONFIG_HOME/xdg-desktop-portal-wlr/config"
asked() { wc -l <"$FM_WORK/asked"; }

desktop() {
    rm -f "$XDG_RUNTIME_DIR"/wayland-* "$XDG_RUNTIME_DIR"/sway-ipc*
    env -u WAYLAND_DISPLAY sway >"$FM_WORK/sway.log" 2>&1 & SWAY=$!; PIDS="$PIDS $SWAY"
    until_ok 150 "sway" sh -c "ls $XDG_RUNTIME_DIR/wayland-?"
    export WAYLAND_DISPLAY=$(basename "$(ls "$XDG_RUNTIME_DIR"/wayland-? | head -1)") SWAYSOCK=$(ls "$XDG_RUNTIME_DIR"/sway-ipc* | head -1)
    wait_socket "$WAYLAND_DISPLAY"
    weston-simple-shm >"$FM_WORK/shm.log" 2>&1 & PIDS="$PIDS $!"
    /usr/libexec/xdg-desktop-portal-wlr -l DEBUG >"$FM_WORK/portal.log" 2>&1 & BACK=$!; PIDS="$PIDS $BACK"
    until_ok 100 "portal of wlroots" busctl --address="$DBUS_SESSION_BUS_ADDRESS" status org.freedesktop.impl.portal.desktop.wlr
    /usr/libexec/xdg-desktop-portal >"$FM_WORK/xdp.log" 2>&1 & FRONT=$!; PIDS="$PIDS $FRONT"
    until_ok 100 "portal" portal_facts version
}
desktop
echo "   portal version $(portal_facts version), sources $(portal_facts AvailableSourceTypes) (1 screens, 2 windows), pointer modes $(portal_facts AvailableCursorModes) (1 hidden, 2 drawn)"
echo "   buffers: shared memory, no DMA-BUF, because this kernel has no DRM device and no udmabuf"

show 5 first bare
judge "the chosen screen of a real wlroots desktop arrives, and moves" "$(seen first)
assert len(f) > 60 and len(set(f)) > 20 and common(f[-1]) == bytes((32, 64, 96, 255))"
[ "$(asked)" = 1 ] || fail "asked $(asked) times"
# This backend answers persist_mode 0: it has no permission that lasts.
show 3 second bare
[ "$(asked)" = 2 ] && [ ! -e "$(TOKEN 1)" ] || fail "asked $(asked) times"
pass "this portal keeps no permission, so each start asks once more, and no token is invented"

# Without a pointer device sway shows no pointer.
/usr/bin/python3 "$HERE/portal_pointer.py" "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" 200 150 $W $H 2>"$FM_WORK/pointer.log" & POINTER=$!; PIDS="$PIDS $POINTER"
sleep 1
show 3 bare bare; show 3 drawn cursor
judge "the pointer is in the picture only when asked for" "
a = frames(W + '/bare.raw', $W, $H)[-1]; b = frames(W + '/drawn.raw', $W, $H)[-1]
n = [sum(pixel(p, $W, x, y) != (32, 64, 96, 255) for y in range(130, 220) for x in range(180, 270)) for p in (a, b)]; print('   changed pixels', n, [(x, y) for y in range(0, $H, 2) for x in range(0, 600, 2) if pixel(b, $W, x, y) != (32, 64, 96, 255)][:4])
assert n[0] == 0 and n[1] > 50"
kill "$POINTER"
show 3 crop bare 1 600,300,250,250
judge "a crop takes the client's window only" "$(seen crop)
assert len(set(f)) > 20 and pixel(f[-1], $W, $W // 2, $H // 2) != (32, 64, 96, 255)"

id=$(swaymsg -t get_tree | sed -n 's/.*"foreign_toplevel_identifier": "\([^"]*\)".*/\1/p' | head -1); [ -n "$id" ] || fail "sway names no window"
echo "Window: $id" >"$FM_WORK/answer"; show 4 window bare
judge "a window is shown alone, fitted into the canvas" "$(seen window)
x = f[-1]; at = [pixel(x, $W, u, v) for u, v in ((5, 5), ($W - 5, $H // 2), ($W // 2, $H // 2), ($W // 2, 20))]; print('  ', at)
assert len(set(f)) > 20 and at[0][:3] == at[1][:3] == (0, 0, 0) and at[2][:3] not in ((0, 0, 0), (32, 64, 96)) and at[3][:3] not in ((0, 0, 0), (32, 64, 96))
assert not any(x[i:i + 3] == bytes((32, 64, 96)) for i in range(0, len(x), 4))"

: >"$FM_WORK/answer"; run_for 5 no screen portal 2 "${W}x$H" 30 bare
[ "$CODE" = 4 ] && [ ! -s "$FM_WORK/no.raw" ] && [ ! -e "$(TOKEN 2)" ] || { cat "$FM_WORK/no.err" >&2; fail "a refused choice gave exit $CODE"; }
pass "an operator who chooses nothing is a refusal"
echo "Monitor: HEADLESS-1" >"$FM_WORK/answer"

"$DESK" screen portal 1 "${W}x$H" 30 bare >"$FM_WORK/cut.raw" 2>"$FM_WORK/cut.err" & S=$!; PIDS="$PIDS $S"
sleep 3; [ -s "$FM_WORK/cut.raw" ] || fail "no picture before the end of the desktop"
stop "$SWAY"; CODE=0; wait "$S" || CODE=$?
[ "$CODE" = 5 ] || { cat "$FM_WORK/cut.err" >&2; fail "the end of the desktop gave exit $CODE"; }
stop "$BACK"; stop "$FRONT"; n=$(asked); desktop
show 5 again bare
judge "after the desktop's restart it is on show again" "$(seen again)
assert len(set(f)) > 20 and common(f[-1]) == bytes((32, 64, 96, 255))"
[ "$(asked)" = $((n + 1)) ] || fail "asked $(($(asked) - n)) times after the restart"

daemon_bundle
before=$(asked); daemon_record show; sleep 8
stop "$SWAY"; stop "$BACK"; stop "$FRONT"; sleep 2; desktop; sleep 8; daemon_end show
# No permission is kept here, so a new start would open the dialog by itself. It needs the operator.
judge "the daemon records Program with the shared screen moving in it, and nothing of it after the desktop's end" "$(program show)
first = on.index(True); gap = on.index(False, first); print('   on show after', first / 10, 's')
assert first < 50 and gap - first > 30 and not any(on[gap:])$MOVES"
[ "$(asked)" = $((before + 1)) ] || fail "asked $(($(asked) - before)) times"
pass "the daemon asked the operator once, and not again by itself"
echo "PASS portal_wlroots"
