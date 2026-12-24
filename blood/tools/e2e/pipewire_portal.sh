#!/bin/sh
# Screen sharing through xdg-desktop-portal (IN-011): a real dbus-daemon, PipeWire and WirePlumber, with a
# SCRIPTED portal (pipewire_portal.py). No GNOME, KDE or wlroots portal takes part.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-desktop
install_desktop dbus python3-dbus-next pipewire pipewire-pulse wireplumber pulseaudio-utils gstreamer1.0-pipewire gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good
need ffmpeg python3 gst-launch-1.0
NO_SERVICES=1; start_session   # a real portal that happens to be installed must not take part
quad "$FM_WORK/quad.raw"
TOKEN="$XDG_STATE_HOME/freemix/screen-3.token"
mode() { echo "$1" >"$FM_WORK/mode"; }
PORTAL=""
stage() { # MODE: a new shared screen, and a portal that offers it
    mode "$1"
    produce fm_shared
    [ -z "$PORTAL" ] || { kill "$PORTAL" 2>/dev/null || true; }
    NODE=$("$DESK" nodes | sed -n 's/^{"id":\([0-9]*\),.*"fm_shared".*/\1/p')
    : >"$FM_WORK/portal.out"
    /usr/bin/python3 "$HERE/pipewire_portal.py" "$FM_WORK" "$NODE" >"$FM_WORK/portal.out" 2>"$FM_WORK/portal.err" & PORTAL=$!; PIDS="$PIDS $PORTAL"
    until_ok 50 "scripted portal" grep -q ready "$FM_WORK/portal.out"
}
SAME="
src = open(W + '/quad.raw', 'rb').read(); want = bytearray(src); want[0::4], want[2::4] = src[2::4], src[0::4]; want[3::4] = b'\xff' * (320 * 240)
print('  ', len(f), 'pictures'); assert len(f) > 30 and all(x == bytes(want) for x in f)
rows = lines(W + '/portal.jsonl'); print('  ', rows)"

run_for 2 none screen portal 3 320x240 25 bare
[ "$CODE" = 7 ] || { cat "$FM_WORK/none.err" >&2; fail "a desktop without a portal (exit $CODE)"; }
pass "a session without a portal is refused as unsupported"

stage ok
run_for 4 first screen portal 3 320x240 25 bare
[ -s "$FM_WORK/first.raw" ] || { cat "$FM_WORK/first.err" "$FM_WORK/portal.err" "$FM_WORK/portal.jsonl" >&2; tail -4 "$FM_WORK/wireplumber.log" >&2; fail "no picture (exit $CODE)"; }
judge "the chosen screen arrives over the portal's own PipeWire connection" "
f = frames(W + '/first.raw', 320, 240)$SAME
assert [r['call'] for r in rows] == ['SelectSources', 'Start', 'OpenPipeWireRemote'] and rows[1]['dialog'] and rows[0]['persist'] == 2 and rows[0]['cursor'] == 1"
[ "$(cat "$TOKEN")" = permission-1 ] && [ "$(stat -c %a "$TOKEN")" = 600 ] || fail "the permission was not kept privately"
pass "the permission is kept, and only for this user"

produce_only() { NODE_OLD=$NODE; produce fm_shared; NODE=$("$DESK" nodes | sed -n 's/^{"id":\([0-9]*\),.*"fm_shared".*/\1/p'); [ "$NODE" = "$NODE_OLD" ] || fail "the shared node changed its id"; }
: >"$FM_WORK/portal.jsonl"; produce_only
run_for 4 second screen portal 3 320x240 25 cursor
judge "the next start shows it without a dialog, and the used token is replaced" "
f = frames(W + '/second.raw', 320, 240)$SAME
assert rows[0]['known'] and rows[0]['old'] == 'permission-1' and not rows[1]['dialog'] and rows[0]['cursor'] == 2
assert open(W + '/state/freemix/screen-3.token').read() == 'permission-2'"

: >"$FM_WORK/portal.jsonl"; mode forged; produce_only
run_for 4 forged screen portal 3 320x240 25 bare
judge "another program on the bus cannot answer for the portal" "
f = frames(W + '/forged.raw', 320, 240)$SAME"

for how in cancel:4 closed:5 nothing:7; do
    mode "${how%:*}"; run_for 4 refused screen portal 3 320x240 25 bare
    [ "$CODE" = "${how#*:}" ] && [ ! -s "$FM_WORK/refused.raw" ] && [ ! -e "$TOKEN" ] ||
        { cat "$FM_WORK/refused.err" >&2; fail "${how%:*} gave exit $CODE"; }
    echo "   ${how%:*}: exit $CODE, $(cat "$FM_WORK/refused.err")"
done
pass "a refusal, a closed session and an empty choice end with their reason and forget the permission"

mode ok; produce_only
"$DESK" screen portal 3 320x240 25 bare >"$FM_WORK/cut.raw" 2>"$FM_WORK/cut.err" & S=$!; PIDS="$PIDS $S"
sleep 2; [ -s "$FM_WORK/cut.raw" ] || fail "no picture before the end of the sharing"
kill -KILL "$P"; CODE=0; wait "$S" || CODE=$?
[ "$CODE" = 5 ] || { cat "$FM_WORK/cut.err" >&2; fail "the end of the sharing gave exit $CODE"; }
pass "when the desktop ends the sharing, the capture ends with a known reason"
