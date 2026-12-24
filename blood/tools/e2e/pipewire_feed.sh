#!/bin/sh
# The daemon's own screen layer (`ScreenFeeds`) on PipeWire and the portal (IN-011): targets, pictures,
# system sound, a producer that goes and returns, and a sharing that the desktop ends. The portal is scripted.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-desktop
need_binary freemix-screen-probe
PATH="$FM_BIN:$PATH"; export PATH
PROBE="$FM_BIN/freemix-screen-probe"
install_desktop dbus python3-dbus-next pipewire pipewire-pulse wireplumber pulseaudio-utils gstreamer1.0-pipewire gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good
need ffmpeg python3 gst-launch-1.0
start_session
export WAYLAND_DISPLAY=wayland-none
quad "$FM_WORK/quad.raw"
produce fm_quad
pactl load-module module-null-sink sink_name=fm_speakers >/dev/null; pactl set-default-sink fm_speakers
ffmpeg -nostdin -loglevel error -re -f lavfi -i "sine=f=997:r=48000:d=120,volume=4.0" -ac 2 -f pulse -device fm_speakers tone >"$FM_WORK/tone.log" 2>&1 & PIDS="$PIDS $!"
sleep 1
"$PROBE" targets >"$FM_WORK/targets.jsonl" || true
judge "on Wayland the targets are the desktop's shares and the video nodes" "
r = [x['key'] for x in lines(W + '/targets.jsonl') if x['kind'] == 'display']; print('  ', r)
assert r == ['portal:session:1', 'portal:session:2', 'portal:session:3', 'portal:session:4', 'pipewire:fm_quad']"

feed() { # NAME KEY FRAMES LIMIT
    mkdir -p "$FM_WORK/$1"; CODE=0
    "$PROBE" x11 key "$2" "$3" "$4" "$FM_WORK/$1" 320x240 bare >"$FM_WORK/$1.jsonl" 2>"$FM_WORK/$1.err" || CODE=$?
}
SEEN="
f = [x for x in r if x['kind'] == 'frame']; print('  ', len(f), 'pictures;', [(x['ms'], x['state']) for x in r if x['kind'] == 'state'])
ppm = open(f[-1]['file'], 'rb').read()[-320 * 240 * 3:]; at = lambda x, y: tuple(ppm[(y * 320 + x) * 3:][:3])
assert (at(5, 5), at(315, 5), at(5, 235), at(315, 235), at(40, 30)) == ((200, 10, 20), (10, 200, 20), (10, 20, 200), (90, 100, 110), (255, 255, 255))"
FM_PROBE_SOUND=1 feed node pipewire:fm_quad 90 15000
judge "a video node goes on show with the system's sound" "
r = lines(W + '/node.jsonl')$SEEN
a = floats(W + '/node/sound.raw'); l = steady(a[0::2], 24000); print('   997 Hz', round(level(l, 997), 4), 'of', len(a) // 2, 'samples')
assert len(a) // 2 > 48000 and abs(level(l, 997) - 0.5 / math.sqrt(2)) < 0.01"

feed back pipewire:fm_quad 100000 14000 & R=$!; PIDS="$PIDS $R"
sleep 3; produce fm_quad; wait "$R" || true
judge "a producer that goes and comes back is picked up again" "
r = lines(W + '/back.jsonl'); s = [x['state'] for x in r if x['kind'] == 'state']; print('  ', s)
i = [k for k, x in enumerate(s) if 'TargetGone { returns: true }' in x]; assert i and any('Live' in x for x in s[:i[0]]) and 'Live' in s[-1]"

echo ok >"$FM_WORK/mode"; NODE=$("$DESK" nodes | sed -n 's/^{"id":\([0-9]*\),.*"fm_quad".*/\1/p')
/usr/bin/python3 "$HERE/pipewire_portal.py" "$FM_WORK" "$NODE" >"$FM_WORK/portal.out" 2>"$FM_WORK/portal.err" & PIDS="$PIDS $!"
until_ok 50 "scripted portal" grep -q ready "$FM_WORK/portal.out"
produce fm_quad
[ "$("$DESK" nodes | sed -n 's/^{"id":\([0-9]*\),.*"fm_quad".*/\1/p')" = "$NODE" ] || fail "the node changed its id"
mkdir -p "$FM_WORK/share"
feed share portal:session:2 100000 14000 & R=$!; PIDS="$PIDS $R"
until_ok 80 "shared picture" grep -q '"index":20,' "$FM_WORK/share.jsonl"
kill -KILL "$P"; wait "$R" || true
judge "a share goes on show, and when the desktop ends it only a new grant brings it back" "
r = lines(W + '/share.jsonl')$SEEN
s = [x['state'] for x in r if x['kind'] == 'state']; assert 'TargetGone { returns: false }' in s[-1]
assert sum(x['call'] == 'Start' for x in lines(W + '/portal.jsonl')) == 1"
[ -s "$XDG_STATE_HOME/freemix/screen-2.token" ] || fail "no permission kept"

echo cancel >"$FM_WORK/mode"; feed no portal:session:1 1 8000
judge "a refusal in the dialog is final and asks no second time" "
s = [x['state'] for x in lines(W + '/no.jsonl') if x['kind'] == 'state']; print('  ', s); assert 'Failed' in s[-1] and 'Denied' in s[-1]
assert sum(x['call'] == 'Start' for x in lines(W + '/portal.jsonl')) == 2"
echo "PASS pipewire_feed"
