#!/bin/sh
# The control for pipewire_devices.sh: the same tone, devices and recorder with nothing of FreeMix, at the same cycle
# of 256 frames. When this machine cannot hold that without a gap, no result of the other script means anything.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
install_desktop dbus pipewire pipewire-bin wireplumber
NO_PULSE=1; start_session; LONG=${SECONDS_LONG:-600}
J="/usr/bin/python3 -B tools/e2e/pipewire_devices.py"
aux() { /usr/bin/python3 -c "print('$2'.join('AUX%d' % c for c in range($1)))"; }
device() { # NAME CLASS CHANNELS
    pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=$1 node.description=$1 media.class=$2 object.linger=true audio.rate=48000 audio.position=[ $(aux "$3" ' ') ] }" >"$FM_WORK/create.log" 2>&1
    until_ok 50 "device $1" sh -c "'$DESK' nodes | grep -q '\"$1\"'"
}
feed() { # DEVICE CHANNELS FILE [MAP]: plays FILE again and again; the process is in FEED
    $J again "$FM_WORK/$3" 2>/dev/null | chrt -f 20 pw-cat --playback --raw --format f32 --rate 48000 --channels "$2" --channel-map "${4:-$(aux "$2" ,)}" \
        -P "{ node.name=feed_$1 node.autoconnect=false stream.dont-remix=true }" --target 0 - >"$FM_WORK/feed.$1.log" 2>&1 & FEED=$!; PIDS="$PIDS $FEED"
    # The session manager would connect it to an output only, never to a microphone.
    IN=$(pw-link -i | grep "^$1:" | sort -V); N=0
    for i in $IN; do
        O="feed_$1:output_${4:-AUX$N}"; N=$((N + 1))
        until_ok 50 "link from $O" sh -c "pw-link '$O' '$i' 2>/dev/null || pw-link -l | grep -A3 '^$O' | grep -q '$i'"
    done
}
$J clicks 16 >"$FM_WORK/c16"
device fm_in16 Audio/Sink 16; device fm_out16 Audio/Sink 16; feed fm_in16 16 c16
pw-link fm_in16:monitor_AUX0 fm_out16:playback_AUX15; pw-link fm_in16:monitor_AUX1 fm_out16:playback_AUX14; sleep 2
pw-metadata -n settings 0 clock.force-quantum "${QUANTUM:-256}" >/dev/null; sleep 2
$J stalls "$((LONG + 4))" >"$FM_WORK/stalls" 2>&1 & PIDS="$PIDS $!"
timeout --foreground "$((LONG + 4))" pw-profiler -J 2>/dev/null | $J misses "$FM_WORK/misses" & PIDS="$PIDS $!"
sleep 2; STARTED=$(/usr/bin/python3 -c 'import time; print(time.monotonic())')
timeout --foreground $((LONG + 5)) chrt -f 20 pw-record --raw --format f32 --rate 48000 --channels 4 --channel-map FL,FR,RL,RR -P '{ node.name=fm_rec node.autoconnect=false }' --target 0 - >"$FM_WORK/long.f32" 2>"$FM_WORK/long.log" & REC=$!; PIDS="$PIDS $REC"
until_ok 50 "recorder" sh -c "pw-link -i | grep -q fm_rec:input_RL"
pw-link fm_in16:monitor_AUX0 fm_rec:input_FL; pw-link fm_out16:monitor_AUX15 fm_rec:input_FR; pw-link fm_out16:monitor_AUX14 fm_rec:input_RL; pw-link fm_in16:monitor_AUX1 fm_rec:input_RR
timeout --foreground $((LONG + 3)) pw-top -b >"$FM_WORK/top" 2>/dev/null & PIDS="$PIDS $!"
wait "$REC" || true
echo "   cycles missed in $LONG s:$(awk '/^[A-Z] / && $9 ~ /^[0-9]+$/ { e[$NF] = $9 } END { for (n in e) printf " %s=%s", n, e[n] }' "$FM_WORK/top")"
WHOLE=yes; $J delay "$FM_WORK/long.f32" "$LONG" >"$FM_WORK/delay" 2>&1 || WHOLE=no
cat "$FM_WORK/delay"; $J blame "$FM_WORK/misses" "$FM_WORK/stalls" "$FM_WORK/delay" "$STARTED" || true
[ "$WHOLE" = yes ] || fail "this machine drops sound without FreeMix"
echo "PASS pipewire_control"
