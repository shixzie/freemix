#!/bin/sh
# A PipeWire server from before 1.2 (IN-005, AU-003): Ubuntu 24.04 with its own 1.0. Direct sound needs a server that
# does not wait for each program, so freemix-desktop must refuse this one at once, and the daemon must carry the same
# channels through parec and pacat instead.
ROOT_SUITE=noble
. tools/e2e/forky_root.sh
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-desktop
PATH="$FM_BIN:$PATH"; export PATH
install_desktop procps python3 curl ffmpeg dbus pipewire pipewire-bin pipewire-pulse wireplumber pulseaudio-utils
case "$(dpkg-query -W -f='${Version}' pipewire)" in 1.0.*) ;; *) fail "this is not an old PipeWire" ;; esac
start_session; make_tokens; pick_ports
J="/usr/bin/python3 -B tools/e2e/pipewire_devices.py"
MAP=aux0,aux1,aux2,aux3
for d in fm_in4 fm_out4; do
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$d node.description=$d media.class=Audio/Sink object.linger=true audio.rate=48000 audio.position=[ AUX0 AUX1 AUX2 AUX3 ] }" >"$FM_WORK/create.log" 2>&1
    until_ok 50 "device $d" sh -c "pactl list short sinks | grep -q '$d'"
done
$J tones 4 0 >"$FM_WORK/t4"
$J again "$FM_WORK/t4" 2>/dev/null | pacat --playback --raw --format=float32le --rate=48000 --channels=4 --channel-map=$MAP --no-remix --device=fm_in4 >"$FM_WORK/feed.log" 2>&1 & PIDS="$PIDS $!"
hear() { timeout --foreground 4 parec --raw --format=float32le --rate=48000 --channels=4 --channel-map=$MAP --no-remix --device="$1.monitor" >"$FM_WORK/$2" 2>"$FM_WORK/$2.log" || true; }
sleep 1; hear fm_in4 before.f32
$J levels "$FM_WORK/before.f32" 4 "{0: [300], 1: [400], 2: [500], 3: [600]}" || fail "the test tones"

CODE=0; timeout --foreground 8 "$DESK" capture fm_in4.monitor 4 3>/dev/null 2>"$FM_WORK/cap.err" || CODE=$?
[ "$CODE" = 7 ] || { cat "$FM_WORK/cap.err" >&2; fail "capture on an old server ends with $CODE and not 7"; }
CODE=0; head -c 4000000 /dev/zero | timeout --foreground 8 "$DESK" play fm_out4 4 2>"$FM_WORK/play.err" || CODE=$?
[ "$CODE" = 7 ] || { cat "$FM_WORK/play.err" >&2; fail "play on an old server ends with $CODE and not 7"; }
hear fm_in4 after.f32
$J levels "$FM_WORK/after.f32" 4 "{0: [300], 1: [400], 2: [500], 3: [600]}" || fail "the refused helper disturbed the device"
pass "direct sound refuses an old server at once, in both directions, and leaves the device as it was"

serve() { # ARGS...
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!; PIDS="$PIDS $DAEMON"; n=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        kill -0 "$DAEMON" 2>/dev/null || { tail -n 5 "$LOG" >&2; fail "the daemon ended before it was ready"; }
        n=$((n + 1)); [ "$n" -lt 150 ] || fail "not ready within 30 seconds"; sleep 0.2
    done
}
media() { # EXPRESSION over p, the output's status, and f, the feeds by input
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && /usr/bin/python3 -c "
import json, sys; d = json.load(open('$FM_WORK/body')); p = d.get('patch_output') or {}; f = {x['input']: x for x in d.get('inputs', d.get('feeds', []))}
$1"
}
serve --native-media; stop_daemon TERM
/usr/bin/python3 - "$BUNDLE/project.json" <<'P'
import json, sys
doc = json.load(open(sys.argv[1])); p = doc.get('project', doc)
row, strip = p['inputs'][0], p['input_audio_strips'][0]
ident = row['id']
row['kind'] = {'SystemAudio': {'config': {'device': 'pulse:fm_in4.monitor', 'backend': 'Auto', 'monitor': True}}}
st = strip['state']; st['follow_video'] = False; st['muted'] = False; st['sends']['master'] = True
st['channel_map'] = {'channels': 4, 'routes': [{'source': 2, 'side': 'Left'}, {'source': 1, 'side': 'Right'}]}
p['main_mix'] = {'desired_program': ident, 'desired_preview': p['inputs'][1]['id']}
p['settings']['video']['dims'] = {'width': 320, 'height': 180}   # only the sound is judged
p['audio_patch'] = {'channels': 4, 'routes': [{'bus': 0, 'side': 'Right', 'channel': 0, 'gain_millidb': 0}, {'bus': 0, 'side': 'Left', 'channel': 3, 'gain_millidb': 0}]}
json.dump(doc, open(sys.argv[1], 'w'))
P
serve --native-media --allow-capture 1 --patch-output pulse:fm_out4 --patch-player /usr/bin/pacat
until_ok 200 "playing output patch" media "sys.exit(p.get('state') != 'playing')"
sleep 4; hear fm_out4 out.f32
$J levels "$FM_WORK/out.f32" 4 "{0: [400], 1: [], 2: [], 3: [500]}" || { media "print(d)" | cut -c1-1500; fail "4 channels through the daemon"; }
pgrep -x parec >/dev/null || fail "the input is not read by parec"
pgrep -f 'freemix-desktop (capture|play)' >/dev/null && fail "the refused helper still runs"
media "print('   input:', f[1]); print('   output:', p); sys.exit(f[1].get('priority') is not None or p.get('priority') is not None)" || fail "a priority is claimed for a program that has none of ours"
pass "the daemon reads and plays the same channels through parec and pacat, by itself for the input"
stop_daemon TERM

# An operator who names the direct player here must be told, and the show goes on.
serve --native-media --allow-capture 1 --patch-output pulse:fm_out4 --patch-player "$(readlink -f "$DESK")"
sleep 6; media "print('   output:', p); sys.exit(p.get('state') == 'playing')" || fail "the direct player seems to play on an old server"
[ "$(api "$VIEWER" GET /api/status)" = 200 ] || fail "the daemon did not go on"
pass "a direct player on an old server is reported as not playing, and the daemon goes on"
echo "PASS pipewire_old"
