#!/bin/sh
# Sound of a device in the real daemon (IN-005, AU-001): a tone goes through a PipeWire sink, whose monitor is an input.
# It must be in the recording without a hole while the device hands over 1,024 and then 2,048 frames at a time; only
# the change itself may cost up to one delivery. Then its reader is stopped for 400 ms: the whole hole must be in the
# media report, and in the session file at its place and length.
# FM_DRY_NOSTOP=1 leaves the stop out: the script must fail then.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd; need_binary freemix-desktop
install_desktop dbus pipewire pipewire-bin pipewire-pulse wireplumber pulseaudio-utils
need ffmpeg python3 curl parec pacat pw-metadata pgrep
start_session
make_tokens; pick_ports
pactl load-module module-null-sink sink_name=fm_desk channels=2 channel_map=front-left,front-right >/dev/null
pactl load-module module-null-sink sink_name=fm_other channels=2 channel_map=front-left,front-right >/dev/null
pactl set-default-sink fm_other
piece() { pw-metadata -n settings 0 clock.force-quantum "$1" >/dev/null || fail "PipeWire took no quantum of $1"; }
piece 1024
/usr/bin/python3 -B tools/e2e/device_reserve.py tone "$FM_WORK/tone.f32"
( while cat "$FM_WORK/tone.f32"; do :; done ) 2>/dev/null | pacat --playback --raw --format=float32le --rate=48000 --channels=2 --latency-msec=200 --device=fm_desk >"$FM_WORK/pacat.log" 2>&1 & PIDS="$PIDS $!"

serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" --native-media "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"; n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended before it was ready"
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
report() { # EXPRESSION over r, the input's row
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -B tools/e2e/device_reserve.py row "$FM_WORK/body" "$1"
}
serve; stop_daemon TERM
/usr/bin/python3 -B tools/e2e/device_reserve.py project "$BUNDLE/project.json"
mkdir -p "$FM_WORK/rec"
serve --allow-capture 1 --record-program "$FM_WORK/rec/show.mkv" --record-on-start --record-track Desk=strip:1 --record-track-codec pcm --allow-record-strip 1
until_ok 150 "sound of the device" report "r['state'] == 'playing'"
parec --raw --format=float32le --rate=48000 --channels=2 --device=fm_desk.monitor >"$FM_WORK/monitor.f32" 2>/dev/null & PIDS="$PIDS $!"
sleep 12; report "print('  1,024 frames:', r) or 950 <= r['device_delivery_frames'] <= 1300" || fail "the report does not name a delivery of 1,024 frames"
report "True" || fail "no report"; cp "$FM_WORK/body" "$FM_WORK/first.json"
piece 2048
# The change itself may cost a part of one delivery. After that nothing may be missing.
sleep 8; report "True" || fail "no report after the change"; cp "$FM_WORK/body" "$FM_WORK/changed.json"
sleep 12; report "print('  2,048 frames:', r) or 1900 <= r['device_delivery_frames'] <= 2500" || fail "the report does not name a delivery of 2,048 frames"
cp "$FM_WORK/body" "$FM_WORK/before.json"
READER=$(pgrep -P "$DAEMON" -f 'freemix-desktop|parec|pulse' | head -1); [ -n "$READER" ] || fail "no reader of the device was found"
echo "  the reader: $(tr '\0' ' ' <"/proc/$READER/cmdline" | cut -c1-120)"
[ -n "${FM_DRY_NOSTOP:-}" ] || { kill -STOP "$READER"; sleep 0.4; kill -CONT "$READER"; }
sleep 5; report "True" || fail "no report after the stop"; cp "$FM_WORK/body" "$FM_WORK/after.json"
stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
FILE=$(find "$FM_WORK/rec" -name 'show*.mkv' | head -1); [ -n "$FILE" ] || fail "no recording"
ffmpeg -nostdin -v error -i "$FILE" -map 0:a:1 -c:a pcm_f32le -f f32le -y "$FM_WORK/desk.f32" || fail "the track does not decode"
set +e
/usr/bin/python3 -B tools/e2e/device_reserve.py judge "$FM_WORK"; code=$?
set -e
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || { keep_sound "$FM_WORK/desk.f32"; fail "the sound of the device"; }
pass "the device's sound is whole with both deliveries, and its one hole is in the report and in the session file"
