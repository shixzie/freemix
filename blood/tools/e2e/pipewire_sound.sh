#!/bin/sh
# System sound through a real PipeWire server (AU-011): what an output plays is captured from its
# monitor by freemix-desktop, which speaks the native protocol itself.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-desktop
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
need ffmpeg python3
start_session
pactl load-module module-null-sink sink_name=fm_speakers sink_properties=device.description=Speakers >/dev/null || fail "no null sink"
pactl set-default-sink fm_speakers
until_ok 50 "null sink" sh -c "pactl list short sinks | grep -q fm_speakers"

"$DESK" nodes >"$FM_WORK/nodes.jsonl" 2>"$FM_WORK/nodes.err" || { cat "$FM_WORK/nodes.err" >&2; fail "nodes"; }
judge "the server's nodes are listed with their names and classes" "
r = lines(W + '/nodes.jsonl'); print('  ', r)
assert any(x['name'] == 'fm_speakers' and x['class'] == 'Audio/Sink' and x['description'] == 'Speakers' for x in r)"

ffmpeg -nostdin -loglevel error -re -f lavfi -i "sine=f=997:r=48000:d=60,volume=4.0,pan=stereo|c0=c0|c1=0.5*c0" -f pulse -device fm_speakers tone >"$FM_WORK/tone.log" 2>&1 &
TONE=$!; PIDS="$PIDS $TONE"
sleep 1
run_for 4 named sound fm_speakers
[ -s "$FM_WORK/named.raw" ] || { cat "$FM_WORK/named.err" "$FM_WORK/pipewire.log" >&2; fail "no sound came (exit $CODE)"; }
judge "a known tone on an output is captured with its frequency, level and channels" "
a = floats(W + '/named.raw'); l, r = steady(a[0::2]), steady(a[1::2])
print('  ', len(a) // 2, 'samples; 997 Hz left', round(level(l, 997), 4), 'right', round(level(r, 997), 4), '; 1500 Hz', round(level(l, 1500), 6), '; rms', round(rms(l), 4))
assert len(a) // 2 > 48000 * 2.5
assert abs(level(l, 997) - 0.5) < 0.01 and abs(level(r, 997) - 0.25) < 0.005
assert level(l, 1500) < 0.001 and abs(rms(l) - 0.5 / math.sqrt(2)) < 0.01"

run_for 3 usual sound default
judge "the default output is found by the session's own setting" "
a = floats(W + '/usual.raw'); l = steady(a[0::2]); print('   level', round(level(l, 997), 4))
assert abs(level(l, 997) - 0.5) < 0.01"

run_for 3 absent sound fm_no_such_output
[ "$CODE" = 5 ] && [ ! -s "$FM_WORK/absent.raw" ] && grep -q 'No such device' "$FM_WORK/absent.err" || fail "an unknown output (exit $CODE)"
pass "an unknown output is refused by name and never replaced by another source"

# A reader that stops: the helper holds a quarter of a second and the players are not disturbed.
mkfifo "$FM_WORK/stuck"
"$DESK" sound fm_speakers >"$FM_WORK/stuck" 2>"$FM_WORK/stuck.err" & S=$!; PIDS="$PIDS $S"
exec 8<"$FM_WORK/stuck"
sleep 1; A=$(awk '/VmRSS/{print $2}' "/proc/$S/status"); sleep 5; B=$(awk '/VmRSS/{print $2}' "/proc/$S/status")
kill -0 "$S" || fail "the capture ended"
E=$(pw-top -b -n 2 | awk '/freemix-listen/{e=$9} END{print e}')
echo "   resident ${A} KiB, five seconds later ${B} KiB, cycle errors in the graph: ${E}"
[ $((B - A)) -lt 4096 ] || fail "a stopped reader made the capture grow"
kill "$S"; exec 8<&-
pass "a reader that stops costs bounded memory and does not stop the graph"

# The server dies under a running capture, and comes back.
"$DESK" sound fm_speakers >"$FM_WORK/cut.raw" 2>"$FM_WORK/cut.err" & S=$!; PIDS="$PIDS $S"
sleep 1; kill -KILL "$PW"; CODE=0; wait "$S" || CODE=$?
[ "$CODE" = 5 ] || fail "the capture ended with $CODE after the server died"
run_for 3 none sound fm_speakers
[ "$CODE" = 3 ] || fail "without a server the exit was $CODE"
kill "$WP" "$PP" "$TONE" 2>/dev/null || true; sleep 0.5
start_pipewire
pactl load-module module-null-sink sink_name=fm_speakers >/dev/null || fail "no null sink after the restart"
ffmpeg -nostdin -loglevel error -re -f lavfi -i "sine=f=440:r=48000:d=30,volume=4.0" -f pulse -device fm_speakers tone >"$FM_WORK/tone.log" 2>&1 & PIDS="$PIDS $!"
sleep 1
run_for 3 again sound fm_speakers
judge "a dead server ends the capture with a known reason, and a new one works after the restart" "
a = floats(W + '/again.raw'); l = steady(a[0::2]); print('   440 Hz', round(level(l, 440), 4), '; 997 Hz', round(level(l, 997), 6))
assert level(l, 440) > 0.3 and level(l, 997) < 0.001"
