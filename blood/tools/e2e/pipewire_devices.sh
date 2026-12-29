#!/bin/sh
# Multichannel sound devices straight over PipeWire (IN-005, AU-003, AU-011): no pipewire-pulse runs here and
# FFmpeg touches no device. Virtual devices of 16 and 8 numbered channels carry one tone per channel through the
# real daemon and out to another device. SECONDS_LONG=600 (the default) is the length of the drift run.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
install_desktop dbus pipewire pipewire-bin wireplumber
need python3 chrt curl pw-cat pw-record pw-link pw-cli pw-metadata
NO_PULSE=1; start_session
make_tokens; pick_ports
# pw-cat fills its buffers on an ordinary thread; late, it would break the test tone and measure nothing.
chrt -f 20 true || fail "this machine allows no real-time priority: nothing could be measured"
LONG=${SECONDS_LONG:-600}
J="/usr/bin/python3 -B tools/e2e/pipewire_devices.py"
aux() { /usr/bin/python3 -c "print('$2'.join('AUX%d' % c for c in range($1)))"; }
device() { # NAME CLASS CHANNELS
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$1 node.description=$1 media.class=$2 object.linger=true audio.rate=48000 audio.position=[ $(aux "$3" ' ') ] }" >"$FM_WORK/create.log" 2>&1
    until_ok 50 "device $1" sh -c "'$DESK' nodes | grep -q '\"$1\"'"
}
unplug() { pw-cli destroy "$1" >/dev/null; until_ok 50 "end of $1" sh -c "! '$DESK' nodes | grep -q '\"$1\"'"; }
feed() { # DEVICE CHANNELS FILE [MAP]: plays FILE again and again; the process is in FEED
    $J again "$FM_WORK/$3" 2>/dev/null | chrt -f 20 pw-cat --playback --raw --format f32 --rate 48000 --channels "$2" --channel-map "${4:-$(aux "$2" ,)}" \
        -P "{ node.name=feed_$1 node.autoconnect=false stream.dont-remix=true }" --target 0 - >"$FM_WORK/feed.$1.log" 2>&1 & FEED=$!; PIDS="$PIDS $FEED"
    # The session manager would connect it to an output only, never to a microphone.
    IN=$(pw-link -i | grep "^$1:" | sort -V); N=0
    for i in $IN; do
        O="feed_$1:output_${4:-AUX$N}"; N=$((N + 1))
        until_ok 50 "link from $O" sh -c "pw-link '$O' '$i' 2>/dev/null || pw-link -l | grep -A3 '^$O' | grep -q '$i'"
    done
}
hear() { # SECONDS SINK CHANNELS FILE
    timeout --foreground "$1" pw-record --raw --format f32 --rate 48000 --channels "$3" --channel-map "$(aux "$3" ,)" -P '{ stream.capture.sink=true stream.dont-remix=true }' \
        --target "$2" - >"$FM_WORK/$4" 2>"$FM_WORK/$4.log" || true
}
serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"; n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || { tail -n 5 "$LOG" >&2; fail "the daemon ended before it was ready"; }
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
media() { # EXPRESSION over p, the output's status, and f, the feeds by input
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -c "
import json, sys; d = json.load(open('$FM_WORK/body')); p = d.get('patch_output') or {}; f = {x['input']: x for x in d.get('inputs', d.get('feeds', []))}
$1"
}

device fm_in16 Audio/Sink 16; device fm_desk8 Audio/Source/Virtual 8; device fm_out16 Audio/Sink 16; device fm_other Audio/Sink 2
$J tones 16 0 >"$FM_WORK/t16"; $J tones 8 50 >"$FM_WORK/t8"; $J clicks 16 >"$FM_WORK/c16"
pgrep -x pipewire-pulse >/dev/null && fail "a PulseAudio server runs"

# The helper alone, one device there and back.
$J loop "$DESK" fm_out16 16 || fail "the round trip through one device"
pass "16 channels go to a device and back, and the reported latency is the measured one"
device fm_tone Audio/Sink 16; feed fm_tone 16 c16; TONE=$FEED; sleep 1
{ timeout --foreground 8 "$DESK" capture fm_tone.monitor 16 3>&1 2>/dev/null || true; } | cat >"$FM_WORK/cap.f32"; kill "$TONE"
$J unbroken "$FM_WORK/cap.f32" 16 1 || fail "an input with a broken tone"
$J again "$FM_WORK/c16" 2>/dev/null | timeout --foreground 12 "$DESK" play fm_out16 16 2>/dev/null & sleep 2
hear 8 fm_out16 16 play.f32; $J unbroken "$FM_WORK/play.f32" 16 1 || fail "an output with a broken tone"; sleep 3; unplug fm_tone
pass "not one block of a steady tone is lost or doubled, in or out"
CODE=0; timeout --foreground 5 "$DESK" play fm_missing 2 </dev/null 2>"$FM_WORK/missing.err" || CODE=$?
[ "$CODE" = 5 ] && grep -q 'No such device' "$FM_WORK/missing.err" || fail "a missing device (exit $CODE)"
pass "a missing device is refused and replaced by no other"
device fm_mic Audio/Source/Virtual 1; $J tones 1 0 >"$FM_WORK/t1"; feed fm_mic 1 t1
timeout --foreground 3 "$DESK" capture fm_mic stereo 3>"$FM_WORK/mic.f32" 2>/dev/null || true
$J levels "$FM_WORK/mic.f32" 2 "{0: [300], 1: [300]}" || fail "a microphone with one channel"
kill "$FEED"; unplug fm_mic
CODE=0; timeout --foreground 5 "$DESK" capture fm_desk8 stereo 3>/dev/null 2>/dev/null || CODE=$?
[ "$CODE" = 7 ] || fail "eight channels as a pair (exit $CODE)"
pass "a microphone with one channel is heard on both sides, and eight channels are never cut down to two"

serve --native-media; stop_daemon TERM
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import copy, json, sys
doc = json.load(open(sys.argv[1])); p = doc.get('project', doc)
row, strip = p['inputs'][0], p['input_audio_strips'][0]
ident = lambda n: n if isinstance(row['id'], int) else {'value': n}
def sound(name): return {'SystemAudio': {'config': {'device': 'pulse:%s' % name, 'backend': 'Auto', 'monitor': True}}}
def patched(n, name, kind, channels, left, right, master, aux):
    r, s = copy.deepcopy(row), copy.deepcopy(strip)
    r.update(id=ident(n), name=name, kind=kind); s.update(input=ident(n))
    st = s['state']; st['follow_video'] = False; st['muted'] = False; st['sends']['master'] = master
    if aux: st['sends']['aux'][aux - 1].update(enabled=True)
    st['channel_map'] = {'channels': channels, 'routes': [{'source': left, 'side': 'Left'}, {'source': right, 'side': 'Right'}]}
    return r, s
# Inputs 1 to 8 are the pairs of the 16-channel device, on Program and the seven aux buses. Input 9 is the 8-channel one, also on Program.
rows = [patched(k + 1, 'Pair %d' % (k + 1), sound('fm_in16.monitor') if k == 0 else {'Alias': {'target': ident(1)}}, 16, 2 * k, 2 * k + 1, k == 0, k) for k in range(8)]
rows.append(patched(9, 'Desk', sound('fm_desk8'), 8, 6, 1, True, 0))
p['inputs'] = [r for r, _ in rows]; p['input_audio_strips'] = [s for _, s in rows]
p['main_mix'] = {'desired_program': ident(1), 'desired_preview': ident(2)}
p['settings']['video']['dims'] = {'width': 320, 'height': 180}   # only the sound is judged
route = lambda bus, side, channel: {'bus': bus, 'side': side, 'channel': channel, 'gain_millidb': 0}
# Channel c of the input leaves on channel 15 - c, so that numbers in order cannot pass by luck.
p['audio_patch'] = {'channels': 16, 'routes': sorted([route(k, s, 15 - 2 * k - o) for k in range(8) for o, s in enumerate(('Left', 'Right'))], key=lambda r: r['channel'])}
json.dump(doc, open(sys.argv[1], 'w'))
P
feed fm_in16 16 t16; IN16=$FEED; feed fm_desk8 8 t8; IN8=$FEED
serve --native-media --allow-capture 1 --allow-capture 9 --patch-output pulse:fm_out16 --patch-player "$(readlink -f "$DESK")"
until_ok 150 "playing output patch" media "sys.exit(p.get('state') != 'playing')"
sleep 3; hear 4 fm_out16 16 out.f32
WANT=$(/usr/bin/python3 -c "print({15 - c: [300 + 100 * c] + {0: [950], 1: [450]}.get(c, []) for c in range(16)})")
$J levels "$FM_WORK/out.f32" 16 "$WANT" || { media "print(d)" | cut -c1-1500; fail "16 channels through the daemon"; }
ps -eo args | grep '[f]reemix-desktop \(capture\|play\)' | sed 's/^/   /'
[ "$(pgrep -cf 'freemix-desktop (capture|play)')" = 3 ] || fail "the devices are not read by freemix-desktop"
pgrep -f 'parec|pacat|-f pulse' >/dev/null && fail "a PulseAudio client runs"
pass "each of 16 channels goes in from one device and out on its own channel of another, through the daemon"

media "print('  ', p); print('  ', {k: v.get('device_latency_frames') for k, v in f.items() if v.get('device_latency_frames') is not None}); sys.exit(not (0 < p['in_flight_frames'] < 9600 and 0 < f[1]['device_latency_frames'] < 4800 and 0 < f[9]['device_latency_frames'] < 4800))" ||
    fail "the latency is not reported"
media "print('   priority:', p.get('priority'), {k: v.get('priority') for k, v in f.items() if v.get('priority')}); sys.exit(p.get('priority') != 'realtime' or f[1].get('priority') != 'realtime')" || fail "the status does not say how the sound threads run"
pass "the daemon reports the measured latency and the priority of both inputs and the output"

# Hot-unplug and return, first of the output and then of an input.
unplug fm_out16
until_ok 50 "report of the lost output" media "sys.exit(not (p['state'] == 'waiting' and p['fault']))"
hear 3 fm_other 2 other.f32
[ "$(wc -c <"$FM_WORK/other.f32")" -gt 384000 ] || fail "the other device was not recorded"
[ -z "$(tr -d '\0' <"$FM_WORK/other.f32" | head -c 1)" ] || fail "the sound moved to another device"
device fm_out16 Audio/Sink 16
until_ok 200 "return of the output" media "sys.exit(p['state'] != 'playing')"
sleep 2; hear 4 fm_out16 16 again.f32; $J levels "$FM_WORK/again.f32" 16 "$WANT" || fail "the output after its return"
unplug fm_in16; kill "$IN16" 2>/dev/null || true
until_ok 100 "report of the lost input" media "print(f[1]['state'], f[1]['fault']); sys.exit(not f[1]['fault'])"
device fm_in16 Audio/Sink 16; feed fm_in16 16 t16; IN16=$FEED
until_ok 200 "return of the input" media "sys.exit(f[1]['state'] != 'playing')"
sleep 3; hear 4 fm_out16 16 back.f32; $J levels "$FM_WORK/back.f32" 16 "$WANT" || fail "the input after its return"
pass "an output and an input that are unplugged are reported, replaced by nothing, and come back with every channel in its place"

# The whole graph changes to 44.1 kHz under the running show, and back.
pw-metadata -n settings 0 clock.force-rate 44100 >/dev/null; sleep 4
hear 4 fm_out16 16 slow.f32; pw-top -b -n 2 | awk '/fm_out16/ { l = $0 } END { print "   " l }'
$J levels "$FM_WORK/slow.f32" 16 "$WANT" || fail "a graph at 44.1 kHz"
pw-metadata -n settings 0 clock.force-rate 0 >/dev/null; sleep 4
hear 4 fm_out16 16 fast.f32; $J levels "$FM_WORK/fast.f32" 16 "$WANT" || fail "the graph back at 48 kHz"
pass "a graph that changes its rate changes neither the tones nor the channels"

# Clicks and a steady tone for ten minutes. One recorder hears the input and the output on one clock.
kill "$IN16"; feed fm_in16 16 c16; IN16=$FEED; sleep 4
$J stalls "$((LONG + 4))" >"$FM_WORK/stalls" 2>&1 & PIDS="$PIDS $!"
timeout --foreground "$((LONG + 4))" pw-profiler -J 2>/dev/null | $J misses "$FM_WORK/misses" & PIDS="$PIDS $!"
sleep 2; STARTED=$(/usr/bin/python3 -c 'import time; print(time.monotonic())')
timeout --foreground $((LONG + 5)) chrt -f 20 pw-record --raw --format f32 --rate 48000 --channels 4 --channel-map FL,FR,RL,RR -P '{ node.name=fm_rec node.autoconnect=false }' --target 0 - >"$FM_WORK/long.f32" 2>"$FM_WORK/long.log" & REC=$!; PIDS="$PIDS $REC"
until_ok 50 "recorder" sh -c "pw-link -i | grep -q fm_rec:input_RL"
pw-link fm_in16:monitor_AUX0 fm_rec:input_FL; pw-link fm_out16:monitor_AUX15 fm_rec:input_FR; pw-link fm_out16:monitor_AUX14 fm_rec:input_RL; pw-link fm_in16:monitor_AUX1 fm_rec:input_RR
# Once a second what the daemon counts, and how busy the machine is, to tell its faults from a stalled machine.
( while sleep 1; do media "import time; print('%.1f frame %s load %s | out: queue %s way %s ppm %s under %s trim %s | in: drop %s under %s' % (time.time() - $(date +%s), d.get('frame'), open('/proc/loadavg').read().split()[0],
    p['buffered_frames'], p['in_flight_frames'], p['correction_ppm'], p['underruns'], p['trimmed_frames'], f[1]['dropped'], f[1]['underruns']))" || true; done ) >"$FM_WORK/watch" 2>&1 & WATCH=$!; PIDS="$PIDS $WATCH"
media "import json; json.dump([p, f[1]], open('$FM_WORK/before', 'w'))"
for p in $(pgrep -f "freemix-desktop (capture|play)"); do echo "   $(chrt -p "$p" | tr "\n" " ")"; done
timeout --foreground $((LONG + 3)) pw-top -b >"$FM_WORK/top" 2>/dev/null & PIDS="$PIDS $!"
wait "$REC" || true; kill "$WATCH" 2>/dev/null || true
# PipeWire counts the cycles that each program missed; pw-top shows the count since its own start.
echo "   cycles missed in $LONG s:$(awk '/^[A-Z] / && $9 ~ /^[0-9]+$/ { e[$NF] = $9 } END { for (n in e) printf " %s=%s", n, e[n] }' "$FM_WORK/top")"
WHOLE=yes; $J delay "$FM_WORK/long.f32" "$LONG" >"$FM_WORK/delay" 2>&1 || WHOLE=no
cat "$FM_WORK/delay"
if ! $J blame "$FM_WORK/misses" "$FM_WORK/stalls" "$FM_WORK/delay" "$STARTED"; then
    $J changes "$FM_WORK/watch" "$FM_WORK/delay"; [ "$WHOLE" = yes ] || fail "$LONG seconds without a break, and not every gap is this machine's"
fi
media "import json; a, b = json.load(open('$FM_WORK/before')); print('   output underruns', p['underruns'] - a['underruns'], 'trimmed', p['trimmed_frames'] - a['trimmed_frames'], 'retries', p['retries'] - a['retries'], 'correction', p['correction_ppm'], 'ppm; input dropped', f[1]['dropped'] - b['dropped'], 'underruns', f[1]['underruns'] - b['underruns'])
print('   reported: input %.1f ms, output queue %.1f ms, output %.1f ms' % (f[1]['device_latency_frames'] / 48, p['buffered_frames'] / 48, p['in_flight_frames'] / 48))
sys.exit(p['underruns'] != a['underruns'] or p['retries'] != a['retries'])" || fail "the output ran dry"
if [ "$WHOLE" = yes ]; then pass "$LONG seconds through the daemon: no click lost, no hole, and a delay that stays"
else pass "$LONG seconds through the daemon: no click lost, and every gap lies by a stall of this machine or by a cycle that another program missed. NOT without a gap: that needs a better machine"; fi

stop_daemon TERM; [ "$STOPPED" = 0 ] || { tail -n 5 "$LOG" >&2; fail "the daemon stopped with $STOPPED"; }
[ -z "$(pgrep -f 'freemix-desktop (capture|play)' || true)" ] || fail "a helper is left"
pass "a stopped daemon takes its helpers with it"
echo "PASS pipewire_devices"
