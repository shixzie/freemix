#!/bin/sh
# Numbered channels on a real PulseAudio server (IN-005, AU-003), whose devices have speaker positions: the output patch
# on a stereo device, and one pair out of a device with four channels. PulseAudio matches channels by name unless it is
# told not to, and then neither gives any sound, while the daemon says "playing".
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
install_desktop pulseaudio pulseaudio-utils
need ffmpeg python3 curl parec pacat pulseaudio
export XDG_RUNTIME_DIR="$FM_WORK/run" HOME="$FM_WORK/home" XDG_CONFIG_HOME="$FM_WORK/config" XDG_STATE_HOME="$FM_WORK/state"
mkdir -p "$XDG_RUNTIME_DIR" "$HOME" "$XDG_CONFIG_HOME" "$XDG_STATE_HOME"; chmod 700 "$XDG_RUNTIME_DIR"
unset PULSE_SERVER PIPEWIRE_REMOTE DISPLAY WAYLAND_DISPLAY 2>/dev/null || true
pulseaudio -n --daemonize=no --exit-idle-time=-1 --log-target=stderr -L module-native-protocol-unix >"$FM_WORK/pulse.log" 2>&1 & PIDS="$PIDS $!"
until_ok 100 "PulseAudio server" pactl info
pactl info | grep -qx 'Server Name: pulseaudio' || { pactl info; fail "this is not PulseAudio itself"; }
QUAD=front-left,front-right,rear-left,rear-right; STEREO=front-left,front-right
pactl load-module module-null-sink sink_name=fm_in "channels=4" "channel_map=$QUAD" rate=48000 format=float32le >/dev/null
pactl load-module module-null-sink sink_name=fm_out "channels=2" "channel_map=$STEREO" rate=48000 format=float32le >/dev/null
make_tokens; pick_ports
/usr/bin/python3 - "$FM_WORK/tones.f32" <<'P'
import array, math, sys
open(sys.argv[1], 'wb').write(array.array('f', (0.1 * math.sin(2 * math.pi * (400 + 100 * c) * i / 48000) for i in range(48000) for c in range(4))).tobytes())
P
( while cat "$FM_WORK/tones.f32"; do :; done ) 2>/dev/null | pacat --playback --raw --format=float32le --rate=48000 --channels=4 --channel-map=$QUAD --device=fm_in >"$FM_WORK/feed.log" 2>&1 & PIDS="$PIDS $!"
serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"; n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended before it was ready"
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
serve --native-media; stop_daemon TERM
# Input 1 is a file, so that the output is judged also when the device gives nothing. Input 2 is channels 2 and 3 of the device.
mkdir -p "$BUNDLE/assets"
ffmpeg -nostdin -v error -f lavfi -i "aevalsrc=0.1*sin(2*PI*1000*t)|0.1*sin(2*PI*1200*t):s=48000:d=120" -c:a pcm_f32le -y "$BUNDLE/assets/tone.wav"
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import copy, json, sys
doc = json.load(open(sys.argv[1])); p = doc.get('project', doc)
row, strip = p['inputs'][0], p['input_audio_strips'][0]
ident = lambda n: n if isinstance(row['id'], int) else {'value': n}
rows = []
for n, name, kind in ((1, 'File', {'Media': {'asset_uri': 'asset://tone.wav'}}), (2, 'Desk', {'SystemAudio': {'config': {'device': 'pulse:fm_in.monitor', 'backend': 'Auto', 'monitor': True}}})):
    r, s = copy.deepcopy(row), copy.deepcopy(strip)
    r.update(id=ident(n), name=name, kind=kind); s.update(input=ident(n))
    st = s['state']; st['follow_video'] = False; st['muted'] = False; st['sends']['master'] = True
    if n == 2: st['channel_map'] = {'channels': 4, 'routes': [{'source': 2, 'side': 'Left'}, {'source': 3, 'side': 'Right'}]}
    rows.append((r, s))
p['inputs'][:2] = [r for r, _ in rows]; p['input_audio_strips'][:2] = [s for _, s in rows]   # the others stay as they are
p['main_mix'] = {'desired_program': ident(1), 'desired_preview': ident(2)}
p['settings']['video']['dims'] = {'width': 320, 'height': 180}
p['audio_patch'] = {'channels': 2, 'routes': [{'bus': 0, 'side': 'Left', 'channel': 0, 'gain_millidb': 0}, {'bus': 0, 'side': 'Right', 'channel': 1, 'gain_millidb': 0}]}
json.dump(doc, open(sys.argv[1], 'w'))
P
serve --native-media --allow-capture 2 --patch-output pulse:fm_out --patch-player "$(readlink -f "$(command -v pacat)")"
playing() { [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -c "import json,sys; sys.exit((json.load(open('$FM_WORK/body')).get('patch_output') or {}).get('state') != 'playing')"; }
until_ok 150 "playing output patch" playing
sleep 4
timeout --foreground 3 parec --raw --format=float32le --rate=48000 --channels=2 --channel-map=$STEREO --device=fm_out.monitor >"$FM_WORK/out.f32" 2>"$FM_WORK/out.err" || true
/usr/bin/python3 -B tools/e2e/sound_levels.py "$FM_WORK/out.f32" 2 "{0: {1000: .1, 600: .1}, 1: {1200: .1, 700: .1}}" 0.5 >"$FM_WORK/said" 2>&1 && ok=1 || { ok=0; keep_sound "$FM_WORK/out.f32"; }
cat "$FM_WORK/said"
grep -q '0:.*1000' "$FM_WORK/said" || fail "the output patch plays nothing on a stereo device of PulseAudio"
pass "the output patch is heard on a stereo device of PulseAudio"
[ "$ok" = 1 ] || fail "channels 3 and 4 of a PulseAudio device"
pass "channels 3 and 4 of a PulseAudio device with speaker positions are the pair that was asked for"
stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
echo "PASS pulse_channels"
