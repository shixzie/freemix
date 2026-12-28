#!/bin/sh
# The real daemon with multichannel sound devices (IN-005, AU-003, AU-010): PipeWire sinks of 8 and 16 discrete
# channels stand in for interfaces, with one tone per channel. The strips' patches decide which channel is heard,
# a 16-channel recording keeps them apart, and the output patch puts buses on single channels of another device.
# It needs a quiet machine: a hole of a few milliseconds in the sound fails a level.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils
need ffmpeg python3 curl parec pacat
# The daemon reads a sound device through FFmpeg. Without this every channel would only be silent.
ffmpeg -hide_banner -devices 2>/dev/null | grep -qw pulse || lacks "an FFmpeg with the pulse device; $(command -v ffmpeg) has none"
if modprobe snd-aloop 2>/dev/null; then echo "  snd-aloop is there, PipeWire sinks are used all the same"; else echo "  no snd-aloop on this kernel: PipeWire sinks"; fi
start_session
make_tokens; pick_ports
AUX8=aux0,aux1,aux2,aux3,aux4,aux5,aux6,aux7
AUX16=$AUX8,aux8,aux9,aux10,aux11,aux12,aux13,aux14,aux15
device() { pactl load-module module-null-sink "sink_name=$1" "channels=$2" "channel_map=$3"; }
device fm_in16 16 $AUX16 >/dev/null; device fm_in8 8 $AUX8 >/dev/null; OUT=$(device fm_out16 16 $AUX16)
device fm_other 2 front-left,front-right >/dev/null; pactl set-default-sink fm_other

# Channel c of a device carries (300 + 100 c) Hz, on the 8-channel one 50 Hz higher.
/usr/bin/python3 - "$FM_WORK" <<'P'
import array, math, sys
for n, up in ((16, 0), (8, 50)):
    one = array.array('f')   # one second, whole periods of every tone
    for i in range(48000):
        for c in range(n): one.append(0.1 * math.sin(2 * math.pi * (300 + up + 100 * c) * i / 48000))
    open('%s/tones%d.f32' % (sys.argv[1], n), 'wb').write(one.tobytes())
P
tones() { # CHANNELS MAP
    ( while cat "$FM_WORK/tones$1.f32"; do :; done ) 2>/dev/null | pacat --playback --raw --format=float32le --rate=48000 "--channels=$1" "--channel-map=$2" \
        --no-remix "--device=fm_in$1" >"$FM_WORK/tones$1.log" 2>&1 & PIDS="$PIDS $!"
}
tones 16 $AUX16; tones 8 $AUX8

levels() { # FILE CHANNELS EXPECTED: EXPECTED is Python, {channel: {tone in Hz: amplitude}}
    /usr/bin/python3 -B tools/e2e/sound_levels.py "$@" 0.5 || { keep_sound "$1"; return 1; }
}
hear() { # DEVICE CHANNELS MAP FILE
    timeout 3 parec --raw --format=float32le --rate=48000 "--channels=$2" "--channel-map=$3" --no-remix "--device=$1.monitor" >"$FM_WORK/$4" 2>"$FM_WORK/$4.err" || true
}
serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"; n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || { tail -n 5 "$LOG" >&2; fail "the daemon ended before it was ready"; }
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
patch_is() { # EXPRESSION over p, the output patch's status
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -c "
import json,sys; p = json.load(open('$FM_WORK/body')).get('patch_output'); sys.exit(0 if ($1) else 1)"
}

serve --native-media; stop_daemon TERM
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import copy, json, sys
doc = json.load(open(sys.argv[1])); p = doc.get('project', doc)
row, strip = p['inputs'][0], p['input_audio_strips'][0]
ident = lambda n: n if isinstance(row['id'], int) else {'value': n}
def sound(name): return {'SystemAudio': {'config': {'device': 'pulse:%s.monitor' % name, 'backend': 'Auto', 'monitor': True}}}
def patched(n, name, kind, channels, left, right, master, aux):
    r, s = copy.deepcopy(row), copy.deepcopy(strip)
    r.update(id=ident(n), name=name, kind=kind); s.update(input=ident(n))
    st = s['state']; st['follow_video'] = False; st['muted'] = False; st['sends']['master'] = master
    if aux: st['sends']['aux'][aux - 1].update(enabled=True)
    st['channel_map'] = {'channels': channels, 'routes': [{'source': left, 'side': 'Left'}, {'source': right, 'side': 'Right'}]}
    return r, s
# Inputs 1 to 8 are the eight pairs of one device: the first reads it, the others are aliases. Their pairs are
# swapped over, so that channel numbers in order cannot pass by luck. Input 9 is the 8-channel device.
rows = [patched(k + 1, 'Pair %d' % (k + 1), sound('fm_in16') if k == 0 else {'Alias': {'target': ident(1)}}, 16, 15 - 2 * k, 14 - 2 * k, k == 0, 1 if k == 3 else 0) for k in range(8)]
rows.append(patched(9, 'Desk', sound('fm_in8'), 8, 6, 1, False, 2))
p['inputs'] = [r for r, _ in rows]; p['input_audio_strips'] = [s for _, s in rows]
p['main_mix'] = {'desired_program': ident(1), 'desired_preview': ident(2)}
p['settings']['video']['dims'] = {'width': 320, 'height': 180}   # only the sound is judged
route = lambda bus, side, channel, gain=0: {'bus': bus, 'side': side, 'channel': channel, 'gain_millidb': gain}
p['audio_patch'] = {'channels': 16, 'routes': sorted([route(0, 'Left', 4), route(0, 'Right', 9), route(1, 'Left', 15), route(1, 'Right', 0, -6000),
    route(2, 'Left', 12), route(2, 'Right', 12), route(0, 'Left', 6, 12000)], key=lambda r: (r['channel'], r['bus'], r['side'] == 'Right'))}
# Channel 6 is 12 dB louder than the others, 0.4, and the device may have -12 dBTP: 0.25.
p['output_ceilings'] = [{'kind': 'Patch', 'millidb': -12000}]
json.dump(doc, open(sys.argv[1], 'w'))
P
TRACK=$(for i in 1 2 3 4 5 6 7 8; do printf '%sstrip:%s' "$([ $i = 1 ] || echo +)" $i; done)
GRANTS=$(for i in 1 2 3 4 5 6 7 8; do printf ' --allow-record-strip %s' $i; done)
PACAT=$(readlink -f "$(command -v pacat)")
# shellcheck disable=SC2086
serve --native-media --allow-capture 1 --allow-capture 9 --record-program "$FM_WORK/band.mkv" --record-on-start --record-track "Band=$TRACK" --record-track-codec pcm $GRANTS \
    --patch-output pulse:fm_out16 --patch-player "$PACAT"
until_ok 150 "playing output patch" patch_is "p['state'] == 'playing'"
sleep 3
hear fm_out16 16 $AUX16 out.f32
# Program is input 1 (1800 and 1700 Hz), aux A input 4 (1200 and 1100 Hz, its right side 6 dB down), aux B input 9 (950 and 450 Hz) on one channel.
# Channel 6 has Program too, at 0.398 before the ceiling. The limiter aims 0.1 dB under it and turns down no other channel here.
PATCHED="{4: {1800: .1}, 6: {1800: .2483}, 9: {1700: .1}, 15: {1200: .1}, 0: {1100: .0501}, 12: {950: .1, 450: .1}}"
# The peak first: a hole in the sound, which fails the levels below, says nothing about the ceiling.
/usr/bin/python3 - "$FM_WORK/out.f32" <<'P' || fail "true-peak ceiling of the output patch"
import array, sys
a = array.array('f'); d = open(sys.argv[1], 'rb').read(); a.frombytes(d[:len(d) // 64 * 64])
peak = max(map(abs, a[6::16])); print('   highest sample of channel 6: %.4f' % peak)
sys.exit(not .24 < peak < .2512)
P
pass "a channel that is too loud is held under the ceiling of the output patch"
levels "$FM_WORK/out.f32" 16 "$PATCHED" || fail "output patch"
pass "Program and two aux buses are each on their own channel of the 16-channel device, and only the one that is too loud is turned down"

pactl unload-module "$OUT"
until_ok 50 "report of the lost device" patch_is "p['state'] == 'waiting' and p['fault']"
hear fm_other 2 front-left,front-right other.f32
levels "$FM_WORK/other.f32" 2 "{}" || fail "the patch moved to the default device"
pass "an unplugged device is reported, and its sound goes to no other device"
device fm_out16 16 $AUX16 >/dev/null; pactl set-default-sink fm_other
until_ok 200 "return of the device" patch_is "p['state'] == 'playing'"
sleep 2; hear fm_out16 16 $AUX16 again.f32
levels "$FM_WORK/again.f32" 16 "$PATCHED" || fail "output patch after the return"
pass "the same device plugged in again has every bus on its channel again"

stop_daemon TERM; [ "$STOPPED" = 0 ] || { tail -n 5 "$LOG" >&2; fail "the daemon stopped with $STOPPED"; }
[ -z "$(pgrep -f 'pulse_wide|client-name=FreeMix' || true)" ] || fail "a helper is left"
FILE=$(find "$FM_WORK" -name 'band*.mkv' | head -1); [ -n "$FILE" ] || fail "no recording"
ffprobe -v error -show_entries stream=codec_type,codec_name,channels:stream_tags=title -of compact "$FILE"
ffmpeg -nostdin -v error -i "$FILE" -map 0:a:1 -c:a pcm_f32le -f f32le -y "$FM_WORK/band.f32" || fail "the track does not decode"
WANT=$(/usr/bin/python3 -c "print({c: {300 + 100 * (15 - c): .1} for c in range(16)})")
levels "$FM_WORK/band.f32" 16 "$WANT" || fail "multichannel recording"
ffmpeg -nostdin -hide_banner -i "$FILE" -map 0:a:1 -af astats=measure_overall=none:measure_perchannel=RMS_level -f null - 2>&1 |
    awk '/RMS level/ { printf "%s%s", n++ ? " " : "   astats RMS dB per channel: ", $NF } END { print ""; exit n != 16 }' || fail "astats"
pass "a 16-channel track of the recording has the right tone on each channel"

# A device that is not there, for the input and the output: the show runs on without them.
sed -i 's/pulse:fm_in8.monitor/pulse:fm_gone.monitor/' "$BUNDLE/project.json"
serve --native-media --allow-capture 1 --allow-capture 9 --patch-output pulse:fm_missing --patch-player "$PACAT"
until_ok 150 "report of the missing device" patch_is "p['state'] != 'playing' and p['fault']"
hear fm_other 2 front-left,front-right other.f32
levels "$FM_WORK/other.f32" 2 "{}" || fail "the missing device was replaced"
[ "$(api "$VIEWER" GET /api/status)" = 200 ] || fail "the show stopped"
pass "a missing device is reported and replaced by no other"
stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
echo "PASS audio_patch"
