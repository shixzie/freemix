#!/bin/sh
# Sound of a device in the real daemon (IN-005, AU-001): a tone goes through a PipeWire sink, whose monitor is an input.
# It must be in the recording without a hole while PipeWire's block is 1,024 and then 2,048 frames; only the change itself
# may cost sound: in the 4 s after it, at most a new block and a piece that FFmpeg reads. The device's sound comes later by
# itself then; what our clock adds to that is judged in pkgs/live_source, device_change_tests. Then its reader is stopped
# for 400 ms: the whole hole must be in the media report, and in the session file at its place and length.
# FFmpeg reads the device in pieces of its own length, whatever the block is. So the reported delivery is judged against
# both, and that check does not tell the two blocks apart: the ranges overlap.
# 4 s, because blocks of 2,048 and pieces of 2,400 meet in the same way only every 3.2 s: the latest piece can come that late.
# The range of the delivery holds for PipeWire before 1.2, where the daemon reads such a device through FFmpeg. From 1.2 on
# freemix-desktop reads it, block by block, and "no delivery that fits" would then be red on a product that is right.
# "Does not tell of the whole stop": less than 13,000 of the 19,200 frames were counted as missing. What waited when the reader
# was stopped covers the rest. No run has tested that limit; in a model a right product went below it in 5 of 1,800 runs,
# by 326 frames at most. So red there by a few hundred frames is no proof of a fault, and red by thousands is one.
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
delivery() { # BLOCK: the report names what the daemon is handed: pieces of FFmpeg's length, late by a part of a block
    report "print('  blocks of $1, read by $READ:', r) or .95 * max($1, $READ) <= r['device_delivery_frames'] <= 1.02 * ($1 + $READ)" ||
        fail "the report names no delivery that fits blocks of $1 frames read in pieces of $READ"
}
report() { # EXPRESSION over r, the input's row
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -B tools/e2e/device_reserve.py row "$FM_WORK/body" "$1"
}
# What FFmpeg hands over at once, in frames: most of its packets, of two channels with 16 bits.
READ=$(timeout 20 ffprobe -v error -f pulse -i fm_desk.monitor -show_entries packet=size -of csv=p=0 -read_intervals '%+#20' 2>"$FM_WORK/ffprobe.err" |
    tr -d ',' | sort -n | uniq -c | sort -rn | awk 'NR == 1 { print int($2 / 4) }')
[ "${READ:-0}" -gt 0 ] || { cat "$FM_WORK/ffprobe.err" >&2; fail "FFmpeg read nothing from the device"; }
serve; stop_daemon TERM
/usr/bin/python3 -B tools/e2e/device_reserve.py project "$BUNDLE/project.json"
mkdir -p "$FM_WORK/rec"
serve --allow-capture 1 --record-program "$FM_WORK/rec/show.mkv" --record-on-start --record-track Desk=strip:1 --record-track-codec pcm --allow-record-strip 1
until_ok 150 "sound of the device" report "r['state'] == 'playing'"
parec --raw --format=float32le --rate=48000 --channels=2 --device=fm_desk.monitor >"$FM_WORK/monitor.f32" 2>/dev/null & PIDS="$PIDS $!"
sleep 12; delivery 1024
report "True" || fail "no report"; cp "$FM_WORK/body" "$FM_WORK/first.json"
piece 2048
# The window in which the change may cost sound. After it nothing may be missing.
sleep 4; report "True" || fail "no report after the change"; cp "$FM_WORK/body" "$FM_WORK/changed.json"
sleep 16; delivery 2048
cp "$FM_WORK/body" "$FM_WORK/before.json"
READER=$(pgrep -P "$DAEMON" -f 'freemix-desktop|parec|pulse' | head -1); [ -n "$READER" ] || fail "no reader of the device was found"
echo "  the reader: $(tr '\0' ' ' <"/proc/$READER/cmdline" | cut -c1-120)"
[ -n "${FM_DRY_NOSTOP:-}" ] || { kill -STOP "$READER"; sleep 0.4; kill -CONT "$READER"; }
sleep 5; report "True" || fail "no report after the stop"; cp "$FM_WORK/body" "$FM_WORK/after.json"
stop_daemon TERM; [ "$STOPPED" = 0 ] || fail "the daemon stopped with $STOPPED"
FILE=$(find "$FM_WORK/rec" -name 'show*.mkv' | head -1); [ -n "$FILE" ] || fail "no recording"
ffmpeg -nostdin -v error -i "$FILE" -map 0:a:1 -c:a pcm_f32le -f f32le -y "$FM_WORK/desk.f32" || fail "the track does not decode"
set +e
/usr/bin/python3 -B tools/e2e/device_reserve.py judge "$FM_WORK" 2048 "$READ"; code=$?
set -e
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || { keep_sound "$FM_WORK/desk.f32"; fail "the sound of the device"; }
pass "the device's sound is whole with both deliveries, and its one hole is in the report and in the session file"
