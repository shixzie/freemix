#!/bin/sh
# Pictures of a PipeWire video node (IN-011): GStreamer's pipewiresink is the producer, WirePlumber the
# session manager, and freemix-desktop the consumer.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-desktop
install_desktop dbus pipewire pipewire-pulse wireplumber pulseaudio-utils gstreamer1.0-pipewire gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good
need ffmpeg python3 gst-launch-1.0
start_session

quad "$FM_WORK/quad.raw"
produce fm_quad
"$DESK" nodes | grep fm_quad

run_for 4 same screen node fm_quad 320x240 25 bare
[ -s "$FM_WORK/same.raw" ] || { cat "$FM_WORK/same.err" "$FM_WORK/fm_quad.log" "$FM_WORK/pipewire.log" >&2; fail "no picture came (exit $CODE)"; }
judge "a video node is captured pixel for pixel" "
f = frames(W + '/same.raw', 320, 240); print('  ', len(f), 'pictures')
assert len(f) > 60
src = open(W + '/quad.raw', 'rb').read(); want = bytearray(src); want[0::4], want[2::4] = src[2::4], src[0::4]; want[3::4] = b'\xff' * (320 * 240)
assert all(x == bytes(want) for x in f)"

produce fm_quad
run_for 3 wide screen node fm_quad 640x360 25 bare
judge "another shape is fitted into the canvas with empty borders" "
f = frames(W + '/wide.raw', 640, 360)[-1]
p = [pixel(f, 640, x, y) for x, y in ((20, 180), (620, 180), (200, 90), (440, 90), (200, 270), (440, 270))]; print('  ', p)
assert p[0][:3] == (0, 0, 0) and p[1][:3] == (0, 0, 0)
assert near(p[2], (200, 10, 20, 255)) and near(p[3], (10, 200, 20, 255)) and near(p[4], (10, 20, 200, 255)) and near(p[5], (90, 100, 110, 255))"

produce fm_quad
run_for 3 crop screen node fm_quad 60x40 25 bare 30,20,60,40
judge "a crop takes exactly the asked pixels" "
f = frames(W + '/crop.raw', 60, 40)[-1]
assert pixel(f, 60, 10, 10) == (255, 255, 255, 255) and pixel(f, 60, 9, 10) == (200, 10, 20, 255) and pixel(f, 60, 11, 10) == (200, 10, 20, 255)"

produce fm_quad
run_for 3 slow screen node fm_quad 320x240 5 bare
judge "the rate is capped and the newest picture wins" "
n = len(frames(W + '/slow.raw', 320, 240)); print('  ', n, 'pictures in three seconds at 5 per second')
assert 11 <= n <= 17"

run_for 3 absent screen node fm_nothing 320x240 25 bare
[ "$CODE" = 5 ] && [ ! -s "$FM_WORK/absent.raw" ] || fail "an unknown node (exit $CODE)"
pass "an unknown node is refused and no other picture is shown"

produce fm_quad
mkfifo "$FM_WORK/stuck"
"$DESK" screen node fm_quad 1920x1080 25 bare >"$FM_WORK/stuck" 2>"$FM_WORK/stuck.err" & S=$!; PIDS="$PIDS $S"
exec 8<"$FM_WORK/stuck"
sleep 2; A=$(awk '/VmRSS/{print $2}' "/proc/$S/status"); sleep 4; B=$(awk '/VmRSS/{print $2}' "/proc/$S/status")
kill -0 "$S" || fail "the capture ended"
echo "   resident ${A} KiB, four seconds later ${B} KiB"
[ $((B - A)) -lt 20000 ] || fail "a stopped reader made the capture grow"
kill "$S"; exec 8<&-
pass "a reader that stops costs bounded memory"

produce fm_quad
"$DESK" screen node fm_quad 320x240 25 bare >"$FM_WORK/cut.raw" 2>"$FM_WORK/cut.err" & S=$!; PIDS="$PIDS $S"
sleep 2; kill -KILL "$P"; CODE=0; wait "$S" || CODE=$?
[ "$CODE" = 5 ] && [ -s "$FM_WORK/cut.raw" ] || { cat "$FM_WORK/cut.err" >&2; fail "the capture ended with $CODE after its producer"; }
produce fm_quad
run_for 3 again screen node fm_quad 320x240 25 bare
judge "a producer that dies ends the capture with a known reason, and a new one works" "
assert len(frames(W + '/again.raw', 320, 240)) > 30"
