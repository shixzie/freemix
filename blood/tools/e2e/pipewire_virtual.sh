#!/bin/sh
# Virtual camera and microphone on Linux (OR-010): the daemon's own device feed drives freemix-desktop over
# the device bridge, and other programs record what it publishes.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-desktop
need_binary freemix-screen-probe
PROBE="$FM_BIN/freemix-screen-probe"
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils gstreamer1.0-pipewire gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good
need ffmpeg python3 gst-launch-1.0 pw-record
start_session
publish() { # SLOT SECONDS SIZE FPS SOUND
    "$PROBE" virtual "$DESK" "$@" >"$FM_WORK/host$1.jsonl" 2>"$FM_WORK/host$1.err" & HOST=$!; PIDS="$PIDS $HOST"
    until_ok 100 "virtual camera $1" sh -c "'$DESK' nodes | grep -q '\"freemix-virtual-$1\"'"
}
publish 1 24 320x240 30 sound
until_ok 100 "virtual microphone" sh -c "pactl list short sources | grep -q freemix-virtual-1-microphone"
"$DESK" nodes | grep freemix | sed 's/^/   /'
pactl list sources | grep -A1 'Name: freemix' | sed 's/^/   /'

timeout --foreground 4 pw-record --target freemix-virtual-1-microphone --format f32 --rate 48000 --channels 2 "$FM_WORK/mic.wav" >"$FM_WORK/rec.log" 2>&1 || true
ffmpeg -nostdin -loglevel error -i "$FM_WORK/mic.wav" -f f32le -y "$FM_WORK/mic.raw" || { cat "$FM_WORK/rec.log" "$FM_WORK/host1.err" >&2; fail "pw-record recorded nothing"; }
SOUND="
l, r = steady(a[0::2]), steady(a[1::2])
print('  ', len(a) // 2, 'samples; left 1 kHz', round(level(l, 1000), 4), '2 kHz', round(level(l, 2000), 5), '; right 2 kHz', round(level(r, 2000), 4), '1 kHz', round(level(r, 1000), 5), '; rms', round(rms(l), 4))
assert abs(level(l, 1000) - 0.5) < 0.01 and abs(level(r, 2000) - 0.25) < 0.005 and level(l, 2000) < 0.002 and level(r, 1000) < 0.002
assert abs(rms(l) - 0.5 / math.sqrt(2)) < 0.01"
judge "pw-record hears Program sound from the virtual microphone" "a = floats(W + '/mic.raw')$SOUND"

timeout --foreground 20 ffmpeg -nostdin -loglevel error -f pulse -i freemix-virtual-1-microphone -ac 2 -ar 48000 -t 3 -f f32le -y "$FM_WORK/pulse.raw" 2>"$FM_WORK/pulse.err" || { cat "$FM_WORK/pulse.err" >&2; fail "FFmpeg could not record the microphone"; }
judge "FFmpeg hears it as a PulseAudio source" "a = floats(W + '/pulse.raw')$SOUND"

CARD="
print('  ', len(f), 'pictures')
bars = []
for x in f:
    assert near(pixel(x, 320, 40, 40), (200, 10, 20, 255), 6) and near(pixel(x, 320, 280, 40), (10, 200, 20, 255), 6)
    assert near(pixel(x, 320, 40, 180), (10, 20, 200, 255), 6) and near(pixel(x, 320, 280, 180), (90, 100, 110, 255), 6)
    white = [i for i in range(80) if pixel(x, 320, i * 4 + 1, 230)[0] > 200]; assert len(white) == 1, white
    bars.append(white[0])
steps = [(b - a) % 80 for a, b in zip(bars, bars[1:])]; print('   steps of the moving column', {s: steps.count(s) for s in sorted(set(steps))})
"
timeout --foreground 5 gst-launch-1.0 -q pipewiresrc target-object=freemix-virtual-1 stream-properties="p,media.type=Video" num-buffers=60 \
    ! videoconvert ! video/x-raw,format=RGBA ! filesink location="$FM_WORK/gst.raw" >"$FM_WORK/gst.log" 2>&1 || true
[ -s "$FM_WORK/gst.raw" ] || { cat "$FM_WORK/gst.log" "$FM_WORK/host1.err" "$FM_WORK/pipewire.log" >&2; fail "GStreamer got no picture"; }
judge "GStreamer sees whole pictures of the virtual camera, in order" "f = frames(W + '/gst.raw', 320, 240)$CARD
assert len(f) >= 50 and steps.count(1) > 0.9 * len(steps) and max(steps) < 5"

run_for 4 own screen node freemix-virtual-1 320x240 30 bare
judge "FreeMix's own capture sees the same camera exactly" "f = frames(W + '/own.raw', 320, 240)$CARD
assert len(f) > 80 and max(steps) < 5 and pixel(f[9], 320, 40, 40) == (200, 10, 20, 255)"

CODE=0; wait "$HOST" || CODE=$?
cat "$FM_WORK/host1.jsonl" | sed 's/^/   /'
[ "$CODE" = 0 ] || { cat "$FM_WORK/host1.err" >&2; fail "the host ended with $CODE"; }
judge "the bridge ran without a fault and dropped next to nothing" "
r = lines(W + '/host1.jsonl')[0]
assert r['fault'] == '' and 'Ended' in r['phase'] and r['sent'] > 600 and r['dropped'] <= 3"
until_ok 30 "end of the devices" sh -c "! '$DESK' nodes | grep -q freemix-virtual"
pass "after a stop the camera and the microphone are gone"

publish 2 60 1920x1080 30 mute
run_for 4 full screen node freemix-virtual-2 1920x1080 30 bare
judge "a full HD camera keeps its rate" "
n = len(frames(W + '/full.raw', 1920, 1080)); print('  ', n, 'pictures in about four seconds'); assert n > 85"
kill -KILL "$PW"; CODE=0; wait "$HOST" || CODE=$?
sed 's/^/   /' "$FM_WORK/host2.jsonl"
[ "$CODE" = 1 ] && grep -q 'Refused' "$FM_WORK/host2.jsonl" || fail "the host did not learn that the server died (exit $CODE)"
pass "when the server dies the host is told, so the daemon can start again"
