#!/bin/sh
# Processing on the project's own audio buses (AU-002) with the real daemon, heard as tones: bus 1 feeds bus 2 and both
# feed bus 3. A rack on bus 2 is heard there and on bus 3, on nothing else, it is saved, it survives a restart, and
# taken out again it leaves no trace in the project. Program is recorded all the time and never changes.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-cli
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
need ffmpeg python3 curl parec pacat
start_session
make_tokens; pick_ports
STEREO=front-left,front-right
device() { pactl load-module module-null-sink "sink_name=$1" "channels=$2" "channel_map=$3"; }
device fm_in 2 $STEREO >/dev/null; device fm_ears 2 $STEREO >/dev/null; device fm_other 2 $STEREO >/dev/null
pactl set-default-sink fm_other
# 400 Hz on the left and 500 Hz on the right, at 0.1.
/usr/bin/python3 - "$FM_WORK/tones.f32" <<'P'
import array, math, sys
one = array.array('f', (0.1 * math.sin(2 * math.pi * (400 + 100 * c) * i / 48000) for i in range(48000) for c in range(2)))
open(sys.argv[1], 'wb').write(one.tobytes())
P
( while cat "$FM_WORK/tones.f32"; do :; done ) 2>/dev/null | pacat --playback --raw --format=float32le --rate=48000 --channels=2 --channel-map=$STEREO \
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
    timeout --foreground 3 parec --raw --format=float32le --rate=48000 --channels=2 --channel-map=$STEREO --no-remix "--device=$1.monitor" >"$FM_WORK/heard.f32" 2>"$FM_WORK/heard.err" || true
    /usr/bin/python3 -B tools/e2e/sound_levels.py "$FM_WORK/heard.f32" 2 "$2" || fail "$3"
    pass "$3"
}

agent() { # METHOD ARGS
    FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" agent call "$1" "$2" --control "$CONTROL" --grant edit --project "$PROJECT" >"$FM_WORK/answer.json" 2>"$FM_WORK/agent.err" </dev/null || { cat "$FM_WORK/answer.json" "$FM_WORK/agent.err" >&2; fail "agent $1 $2"; }
}
rack() { # METHOD BUS MORE: with the guards of the rack as it is now
    agent dsp.get "{\"audioBus\":\"$2\"}"
    guards=$(/usr/bin/python3 -c "
import json, time; d = json.load(open('$FM_WORK/answer.json'))
def find(v):
    if isinstance(v, dict):
        if 'fingerprint' in v: return v
        v = list(v.values())
    return next((r for r in map(find, v) if r), None) if isinstance(v, list) else None
r = find(d); print(json.dumps(dict({k: d[k] for k in ('project', 'log', 'revision')}, generation=r['generation'], fingerprint=r['fingerprint'], retryKey='rack-%d' % time.monotonic_ns()))[1:-1])") || fail "guards of bus $2"
    agent "$1" "{\"audioBus\":\"$2\",$guards${3:+,$3}}"
}
buses() { # A B C, amplitudes on outputs 1, 2 and 3
    n=0
    for level in "$1" "$2" "$3"; do
        n=$((n + 1)); monitor source "output:$n"
        [ "$level" = 0 ] && want="{}" || want="{0: {400: $level}, 1: {500: $level}}"
        hear fm_ears "$want" "$4: bus $n at $level"
    done
}
racks_saved() { /usr/bin/python3 -c "
import json, sys; doc = json.load(open('$BUNDLE/project.json')); p = doc.get('project', doc)
sys.exit(0 if [bool(b.get('dsp')) for b in p['audio_buses']] == $1 and (any($1) or 'dsp' not in json.dumps(p['audio_buses'])) else 1)"; }

serve --native-media; stop_daemon TERM
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import copy, json, sys
doc = json.load(open(sys.argv[1])); p = doc.get('project', doc)
ident = lambda like, n: n if isinstance(like, int) else {'value': n}
one = p['inputs'][0]['id']; first = one if isinstance(one, int) else one['value']
for r, s in zip(p['inputs'], p['input_audio_strips']):
    st = s['state']; mine = r['id'] == one
    st['sends']['master'] = mine
    if mine:
        r['kind'] = {'SystemAudio': {'config': {'device': 'pulse:fm_in.monitor', 'backend': 'Auto', 'monitor': True}}}
        st['follow_video'] = False; st['muted'] = False
        st['channel_map'] = {'channels': 2, 'routes': [{'source': 0, 'side': 'Left'}, {'source': 1, 'side': 'Right'}]}
p['main_mix'] = {'desired_program': one, 'desired_preview': p['inputs'][1]['id']}
p['settings']['video']['dims'] = {'width': 320, 'height': 180}   # only the sound is judged
bus, out = p['audio_buses'][0], p['outputs'][0]
def make(n, name, to):
    b = copy.deepcopy(bus); b.update(id=ident(bus['id'], n), name=name, sends=[{'destination': ident(bus['id'], k)} for k in to]); return b
p['audio_buses'] = [make(1, 'Root', [2, 3]), make(2, 'Branch', [3]), make(3, 'Sum', [])]
keep = [o for o in p['outputs'] if (o['id'] if isinstance(o['id'], int) else o['id']['value']) > 3]
p['outputs'] = [dict(copy.deepcopy(out), id=ident(out['id'], n), name='Output %d' % n, audio_source=ident(bus['id'], n)) for n in (1, 2, 3)] + keep
json.dump(doc, open(sys.argv[1], 'w'))
P
PROJECT=$(/usr/bin/python3 -c "import json; i = json.load(open('$BUNDLE/project.json'))['project']['id']; print(i['value'] if isinstance(i, dict) else i)")
PACAT=$(readlink -f "$(command -v pacat)")
run() { serve --native-media --allow-capture 1 --control-listen "$CONTROL" --headphone-output pulse:fm_ears --headphone-player "$PACAT" "$@"; until_ok 150 "playing headphones" ears_are playing; }
run --record-program "$FM_WORK/program.mkv" --record-on-start --record-track "Air=program" --record-track-codec pcm
buses .1 .1 .2 "no racks"
rack dsp.setPolarity 2 '"inverted":true'
buses .1 .1 0 "bus 2 upside down, so it takes bus 1 out of bus 3"
rack dsp.setPolarity 2 '"inverted":false'
buses .1 .1 .2 "turned back"
rack dsp.setLimiter 2 '"enabled":true,"ceilingMillidb":-30000,"releaseUs":500000'
buses .1 .03162 .13162 "a limiter at -30 dB on bus 2"
hear fm_other "{}" "the default device plays nothing"
stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
racks_saved "[False, True, False]" || fail "only bus 2 has a rack in the project"
pass "the rack is saved with its bus, and the others have none"
FILE=$(film "$FM_WORK/program.mkv") || fail "the recording"; mv "$FILE" "$FM_WORK/first.mkv"
run
buses .1 .03162 .13162 "after a restart"
rack dsp.setLimiter 2 '"enabled":false,"ceilingMillidb":-30000,"releaseUs":500000'
buses .1 .1 .2 "the limiter off"
rack dsp.reset 2
buses .1 .1 .2 "the rack taken out"
stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
racks_saved "[False, False, False]" || fail "a rack is left in the project"
pass "a rack taken out leaves no trace in the project"
[ -z "$(pgrep -f 'client-name=FreeMix' || true)" ] || fail "a player is left"
FILE="$FM_WORK/first.mkv"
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
        other = max(at(x, f) for f in (600, 700, 800, 900, 1000, 1200, 1500)); seen += 1; top = max(top, other)
        if abs(rms - .1) > .002 or other > .0002: bad.append((k / 2, c, round(rms, 4), round(other, 5)))
print('   %d s of Program, %d looks, other tones %.6f at most' % (len(a) // 96000, seen, top))
if bad or seen < 40: sys.exit('  wrong (second, side, level, other tones): %s' % bad[:8])
P
pass "Program was the same all the time"
