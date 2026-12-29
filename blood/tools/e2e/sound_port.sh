#!/bin/sh
# `freemix.sound_port` against a real PipeWire server and session manager: the list, a device that comes, a device that
# goes, another default, a session manager that ends, and the end of the server. Then what the port costs over the same
# questions put directly, taking turns. That is printed and not
# judged: it is the cost of asking for one list, not of carrying sound.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-sound-probe
install_desktop dbus pipewire pipewire-bin wireplumber
PROBE="$FM_BIN/freemix-sound-probe"
CODE=0; XDG_RUNTIME_DIR="$FM_WORK/none" "$PROBE" list >"$FM_WORK/none.out" 2>&1 || CODE=$?
[ "$CODE" = 1 ] && grep -qx 'no answer: the sound service of this system does not run or refuses this program' "$FM_WORK/none.out" || fail "a machine without a sound server: $(cat "$FM_WORK/none.out")"
pass "no server is not an empty list"
NO_PULSE=1; start_session
now() { /usr/bin/python3 -c 'import time; print(int(time.monotonic() * 1000))'; }
device() { # NAME CLASS
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$1 node.description=\"$1 é\" media.class=$2 object.linger=true audio.rate=48000 audio.position=[ FL FR ] }" >/dev/null
}
number() { pw-cli ls Node | awk -v n="\"$1\"" '/^\tid / { id = $2 + 0 } $1 == "node.name" && $3 == n { print id }'; }
seen() { until_ok 50 "$1" grep -qE "$2" "$FM_WORK/watch"; }
device fm_first Audio/Sink; until_ok 50 "first device" sh -c "pw-cli ls Node | grep -q fm_first"
"$PROBE" watch 120 >"$FM_WORK/watch" 2>"$FM_WORK/watch.err" & WATCH=$!; PIDS="$PIDS $WATCH"
seen "whole list" ' settled$'
grep -qE ' \+ [0-9]+ Output pipewire:fm_first .* fm_first é$' "$FM_WORK/watch" || fail "the device that was there is not listed"
seen "default" 'default Output pipewire:fm_first'
T1=$(now); device fm_second Audio/Sink; seen "device that came" ' \+ [0-9]+ Output pipewire:fm_second '
device fm_mic Audio/Source/Virtual; seen "microphone that came" ' \+ [0-9]+ Input pipewire:fm_mic '
# Without its type the session manager (WirePlumber 0.4.17) leaves the wish where it is.
pw-metadata 0 default.configured.audio.sink '{ "name": "fm_second" }' Spa:String:JSON >/dev/null; seen "new default" 'default Output pipewire:fm_second'
T2=$(now); pw-cli destroy "$(number fm_second)" >/dev/null; seen "device that went" ' - [0-9]+ pipewire:fm_second$'
kill "$WP"; seen "end of the session manager" 'default Output none'
kill -0 "$WATCH" 2>/dev/null || fail "the watch ended with the session manager"
"$PROBE" cost "${ROUNDS:-300}" >"$FM_WORK/cost" 2>"$FM_WORK/cost.err" || fail "cost: $(cat "$FM_WORK/cost.err")"
kill "$PW"; CODE=0; wait "$WATCH" || CODE=$?
[ "$CODE" = 1 ] && grep -qx 'no answer: the sound service ended' "$FM_WORK/watch.err" || fail "end of the server: exit $CODE, $(cat "$FM_WORK/watch.err")"
cat "$FM_WORK/watch"
/usr/bin/python3 - "$FM_WORK" "$T1" "$T2" <<'P' || fail "the figures could not be read"
import statistics as st, sys
w, came, went = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
rows = [l.split(' ', 2) for l in open(w + '/watch')]
at = lambda sign, name: next(int(r[0]) for r in rows if r[1] == sign and name in r[2])
print('   told %d ms after the command to add began, %d ms after the one to remove (both include starting pw-cli)' % (at('+', 'fm_second') - came, at('-', 'fm_second') - went))
pairs = [tuple(map(int, l.split())) for l in open(w + '/cost')]
port, bare = (st.median(p[i] for p in pairs) for i in (0, 1))
d = sorted(a - b for a, b in pairs); n = len(d); diff = st.median(d)
error = 0.93 * (d[3 * n // 4] - d[n // 4]) / n ** 0.5
print('   connect, list, defaults, close: port %.1f us, direct %.1f us, paired difference %+.1f us (quartiles %+.1f %+.1f), %d pairs; standard error of the difference %.1f us' % (port / 1e3, bare / 1e3, diff / 1e3, d[n // 4] / 1e3, d[3 * n // 4] / 1e3, n, error / 1e3))
P
pass "sound_port"
