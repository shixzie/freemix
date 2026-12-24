#!/bin/sh
# The operator's headphones on Linux (AU-008) with the real daemon: a PipeWire sink of their own, on which a source,
# cues before and after the fader, level, dim and mute are heard, while Program and every other device do not change.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-cli
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
need ffmpeg python3 curl parec pacat
start_session
make_tokens; pick_ports
AUX6=aux0,aux1,aux2,aux3,aux4,aux5; STEREO=front-left,front-right
device() { pactl load-module module-null-sink "sink_name=$1" "channels=$2" "channel_map=$3"; }
device fm_in 6 $AUX6 >/dev/null; EARS=$(device fm_ears 2 $STEREO); device fm_other 2 $STEREO >/dev/null
pactl set-default-sink fm_other
# Channel c carries (400 + 100 c) Hz at 0.1.
/usr/bin/python3 - "$FM_WORK/tones.f32" <<'P'
import array, math, sys
one = array.array('f', (0.1 * math.sin(2 * math.pi * (400 + 100 * c) * i / 48000) for i in range(48000) for c in range(6)))
open(sys.argv[1], 'wb').write(one.tobytes())
P
( while cat "$FM_WORK/tones.f32"; do :; done ) 2>/dev/null | pacat --playback --raw --format=float32le --rate=48000 --channels=6 --channel-map=$AUX6 \
    --no-remix --device=fm_in >"$FM_WORK/tones.log" 2>&1 & PIDS="$PIDS $!"

serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"; n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || { tail -n 5 "$LOG" >&2; fail "the daemon ended before it was ready"; }
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
monitor() { FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" remote "$CONTROL" monitor "$@" >"$FM_WORK/cli.out" 2>&1 || { cat "$FM_WORK/cli.out" >&2; fail "monitor $*"; }; }
ears_are() { monitor show; grep -q "^headphones=$1 " "$FM_WORK/cli.out"; } # STATE AND FAULT
hear() { # DEVICE EXPECTED WHAT
    sleep 1   # past every ramp and the buffers
    timeout 3 parec --raw --format=float32le --rate=48000 --channels=2 --channel-map=$STEREO --no-remix "--device=$1.monitor" >"$FM_WORK/heard.f32" 2>"$FM_WORK/heard.err" || true
    /usr/bin/python3 -B tools/e2e/sound_levels.py "$FM_WORK/heard.f32" 2 "$2" || fail "$3"
    pass "$3"
}

serve --native-media; stop_daemon TERM
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import copy, json, sys
doc = json.load(open(sys.argv[1])); p = doc.get('project', doc)
row, strip = p['inputs'][0], p['input_audio_strips'][0]
ident = lambda n: n if isinstance(row['id'], int) else {'value': n}
def pair(n, name, kind, left, master, aux, muted, gain):
    r, s = copy.deepcopy(row), copy.deepcopy(strip)
    r.update(id=ident(n), name=name, kind=kind); s.update(input=ident(n))
    st = s['state']; st['follow_video'] = False; st['muted'] = muted; st['sends']['master'] = master
    st[next(k for k in st if k.startswith('gain') or k.startswith('fader'))] = gain
    if aux: st['sends']['aux'][aux - 1].update(enabled=True)
    st['channel_map'] = {'channels': 6, 'routes': [{'source': left, 'side': 'Left'}, {'source': left + 1, 'side': 'Right'}]}
    return r, s
# 1 is on air. 2 waits: muted, its fader 12 dB down. 3 is on aux A only.
rows = [pair(1, 'On air', {'SystemAudio': {'config': {'device': 'pulse:fm_in.monitor', 'backend': 'Auto', 'monitor': True}}}, 0, True, 0, False, 0),
    pair(2, 'Waiting', {'Alias': {'target': ident(1)}}, 2, True, 0, True, -12000), pair(3, 'Aux', {'Alias': {'target': ident(1)}}, 4, False, 1, False, 0)]
# The other inputs of the default show stay, and give no sound.
for r, s in list(zip(p['inputs'], p['input_audio_strips']))[3:]:
    s['state']['sends']['master'] = False; rows.append((r, s))
p['inputs'] = [r for r, _ in rows]; p['input_audio_strips'] = [s for _, s in rows]
p['main_mix'] = {'desired_program': ident(1), 'desired_preview': ident(2)}
p['settings']['video']['dims'] = {'width': 320, 'height': 180}   # only the sound is judged
json.dump(doc, open(sys.argv[1], 'w'))
P
PACAT=$(readlink -f "$(command -v pacat)")
serve --native-media --allow-capture 1 --control-listen "$CONTROL" --record-program "$FM_WORK/program.mkv" --record-on-start --record-track "Air=program" --record-track-codec pcm \
    --headphone-output pulse:fm_ears --headphone-player "$PACAT"
until_ok 150 "playing headphones" ears_are playing
hear fm_ears "{0: {400: .1}, 1: {500: .1}}" "the headphones play Master"
hear fm_other "{}" "the default device plays nothing"
monitor cue 2
hear fm_ears "{0: {600: .1}, 1: {700: .1}}" "a cue before the fader is heard in full, though the input is muted and 12 dB down"
monitor tap afl
hear fm_ears "{0: {600: .02512}, 1: {700: .02512}}" "after the fader it is 12 dB lower"
monitor cue 3
hear fm_ears "{0: {600: .02512, 800: .1}, 1: {700: .02512, 900: .1}}" "a second cue is heard beside it"
monitor uncue all; monitor source aux1
hear fm_ears "{0: {800: .1}, 1: {900: .1}}" "without a cue the chosen source is back, here aux A"
monitor source program; monitor level -6
hear fm_ears "{0: {400: .05012}, 1: {500: .05012}}" "the level is the headphones' own"
monitor dim on; monitor level 0
hear fm_ears "{0: {400: .01}, 1: {500: .01}}" "dim is 20 dB"
monitor mute on
hear fm_ears "{}" "mute is silence"
monitor mute off; monitor dim off
monitor show; grep -q '^headphones=playing source=program level=0 dim=off mute=off tap=afl' "$FM_WORK/cli.out" || fail "the report of the monitor"

pactl unload-module "$EARS"
until_ok 50 "report of the lost device" ears_are "waiting fault=lost"
hear fm_other "{}" "unplugged headphones are reported, and their sound goes to no other device"
device fm_ears 2 $STEREO >/dev/null; pactl set-default-sink fm_other
until_ok 200 "return of the device" ears_are playing
hear fm_ears "{0: {400: .1}, 1: {500: .1}}" "plugged in again they play as before"
stop_daemon TERM; [ "$STOPPED" = 0 ] || { tail -n 5 "$LOG" >&2; fail "the daemon stopped with $STOPPED"; }
[ -z "$(pgrep -f 'client-name=FreeMix' || true)" ] || fail "a player is left"

# Everything above, as Program was recorded: one steady tone on each side in every half second.
FILE=$(find "$FM_WORK" -name 'program*.mkv' | head -1); [ -n "$FILE" ] || fail "no recording"
ffmpeg -nostdin -v error -i "$FILE" -map 0:a:1 -c:a pcm_f32le -f f32le -y "$FM_WORK/program.f32" || fail "the recording does not decode"
/usr/bin/python3 - "$FM_WORK/program.f32" <<'P' || fail "Program changed while the operator listened"
import array, math, sys
a = array.array('f'); a.frombytes(open(sys.argv[1], 'rb').read())
N, bad, seen, top = 24000, [], 0, 0.0
win = [(1 - math.cos(2 * math.pi * i / N)) / N * 2 for i in range(N)]
def at(x, f):
    w = 2 * math.pi * f / 48000
    return math.hypot(sum(v * math.sin(w * i) for i, v in enumerate(x)), sum(v * math.cos(w * i) for i, v in enumerate(x)))
for k in range(48000 * 2 // N, len(a) // 2 // N - 1, 2):
    for c, own in ((0, 400), (1, 500)):
        x = [v * w for v, w in zip(a[2 * k * N + c:2 * (k + 1) * N + c:2], win)]
        rms = math.sqrt(2 * sum(v * v for v in a[2 * k * N + c:2 * (k + 1) * N + c:2]) / N)
        other = max(at(x, f) for f in (600, 700, 800, 900)); seen += 1; top = max(top, other)
        if abs(rms - .1) > .002 or other > .0002: bad.append((k / 2, c, round(rms, 4), round(other, 5)))
print('   %d s of Program, %d looks, other tones %.6f at most' % (len(a) // 96000, seen, top))
if bad or seen < 40: sys.exit('  wrong (second, side, level, other tones): %s' % bad[:8])
P
pass "Program was the same all the time"
