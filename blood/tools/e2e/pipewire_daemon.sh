#!/bin/sh
# The real daemon on a PipeWire desktop: a granted video node and the system's sound go into the show
# (IN-011, AU-011), and Program comes out as a virtual camera and microphone that other programs record (OR-010).
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils gstreamer1.0-pipewire gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good
need ffmpeg python3 curl gst-launch-1.0 pw-record
start_session
make_tokens; pick_ports
quad "$FM_WORK/quad.raw"
produce fm_quad
pactl load-module module-null-sink sink_name=fm_speakers >/dev/null; pactl set-default-sink fm_speakers
ffmpeg -nostdin -loglevel error -re -f lavfi -i "sine=f=997:r=48000:d=300,volume=2.0" -ac 2 -f pulse -device fm_speakers tone >"$FM_WORK/tone.log" 2>&1 & PIDS="$PIDS $!"

serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"
    n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended before it was ready"
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
serve --native-media; stop_daemon TERM
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import json, sys
p = json.load(open(sys.argv[1])); project = p.get('project', p)
row = project['inputs'][0]
row['kind'] = {'ScreenCapture': {'config': {'screen': 1, 'window': 'pipewire:fm_quad', 'fps': 30, 'cursor': False, 'audio': True}}}
project['main_mix'] = {'desired_program': row['id'], 'desired_preview': project['inputs'][1]['id']}
print('  ', json.dumps({k: row[k] for k in ('id', 'name', 'kind')}), project['settings']['video'], project['settings']['frame_rate'])
json.dump(p, open(sys.argv[1], 'w'))
P
if FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" timeout --foreground 20 "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" --native-media >"$FM_WORK/refused.log" 2>&1; then :; fi
grep -q 'allow-capture 1' "$FM_WORK/refused.log" || { tail -3 "$FM_WORK/refused.log" >&2; fail "a screen input without a grant"; }
pass "without --allow-capture the daemon does not open it"

serve --native-media --allow-capture 1 --virtual-camera 1=program,audio=required --virtual-camera-component "$FM_BIN/freemix-desktop"
until_ok 150 "virtual camera" sh -c "'$DESK' nodes | grep -q '\"freemix-virtual-1\"'"
until_ok 100 "virtual microphone" sh -c "pactl list short sources | grep -q freemix-virtual-1-microphone"
sleep 3
SIZE=$(/usr/bin/python3 -c "import json;p=json.load(open('$BUNDLE/project.json'));d=p.get('project',p)['settings']['video']['dims'];print(d['width'],d['height'])")
timeout --foreground 8 gst-launch-1.0 -q pipewiresrc target-object=freemix-virtual-1 stream-properties="p,media.type=Video" num-buffers=60 \
    ! videoconvert ! video/x-raw,format=RGBA ! filesink location="$FM_WORK/show.raw" >"$FM_WORK/gst.log" 2>&1 || true
timeout --foreground 4 pw-record --target freemix-virtual-1-microphone --format f32 --rate 48000 --channels 2 "$FM_WORK/show.wav" >"$FM_WORK/rec.log" 2>&1 || true
ffmpeg -nostdin -loglevel error -i "$FM_WORK/show.wav" -f f32le -y "$FM_WORK/show.f32" || fail "pw-record recorded nothing"
[ -s "$FM_WORK/show.raw" ] || { cat "$FM_WORK/gst.log" >&2; fail "no picture from the virtual camera"; }
judge "Program with the captured node reaches a program that opens the virtual camera" "
w, h = map(int, '$SIZE'.split()); f = frames(W + '/show.raw', w, h); x = f[-1]; print('  ', len(f), 'pictures of', w, 'x', h)
iw = h * 4 // 3; left = (w - iw) // 2; at = lambda u, v: pixel(x, w, left + int(iw * u), int(h * v))
p = [at(.2, .7), at(.8, .7), at(.2, .3), at(.8, .3)]; print('  ', p)
assert near(p[2], (200, 10, 20, 255), 6) and near(p[3], (10, 200, 20, 255), 6) and near(p[0], (10, 20, 200, 255), 6) and near(p[1], (90, 100, 110, 255), 6)"
judge "Program sound with the captured system sound reaches the virtual microphone without a hole" "
a = floats(W + '/show.f32'); l = a[0::2]; x = steady(l); print('   997 Hz', round(level(x, 997), 4), '; rms', round(rms(x), 4))
holes = [k for k in range(len(l) - 96000, len(l) - 4800, 48) if max(map(abs, l[k:k + 48])) < 0.02]; print('  ', len(holes), 'silent ms in the last two seconds')
assert abs(level(x, 997) - 0.1767) < 0.01 and abs(rms(x) - level(x, 997) / math.sqrt(2)) < 0.005 and not holes"
stop_daemon TERM
[ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
until_ok 50 "end of the devices" sh -c "! '$DESK' nodes | grep -q freemix-virtual"
[ -z "$(pgrep -f 'freemix-desktop (screen|sound|freemix-device-bridge)' || true)" ] || fail "a helper is left"
pass "a stopped daemon takes its devices and helpers with it"
echo "PASS pipewire_daemon"
