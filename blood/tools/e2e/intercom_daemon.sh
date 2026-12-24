#!/bin/sh
# Intercom channels in the real daemon (AU-008): who hears whom, how late, and what a page and a return feed get.
# Real headless Chromium guests over WebRTC, set up through freemix-cli. FM_RUNS (3) times over.
# The listening page plays in a real Chromium, and what comes out of its loudspeaker (a PulseAudio null sink) is measured.
# Needs freemixd and freemix-cli in $FM_BIN, chromium, ffmpeg, pulseaudio, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
web_install pulseaudio pulseaudio
web_install parec pulseaudio-utils
trap 'pkill -KILL -x pulseaudio 2>/dev/null || true; pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true' EXIT
export PYTHONPATH=tools/e2e
# The listening page has a loudspeaker of its own. Everything else plays into another one.
export XDG_RUNTIME_DIR="$FM_WORK/run" PULSE_SERVER="unix:$FM_WORK/run/pulse/native"; mkdir -p -m 700 "$XDG_RUNTIME_DIR/pulse"
HOME="$FM_WORK/run" pulseaudio -n --daemonize=no --exit-idle-time=-1 --disable-shm=yes --log-target=file:"$FM_WORK/pulse.log" \
    -L "module-native-protocol-unix auth-anonymous=1 socket=$FM_WORK/run/pulse/native" -L "module-null-sink sink_name=fm_rest" >/dev/null 2>&1 &
i=0; until pactl info >/dev/null 2>&1; do i=$((i + 1)); [ "$i" -lt 100 ] || { cat "$FM_WORK/pulse.log"; echo "FAIL no sound server"; exit 1; }; sleep 0.1; done
root="$FM_WORK"; n=1
while [ "$n" -le "${FM_RUNS:-3}" ]; do
    export FM_WORK="$root/intercom-$n"; mkdir -p "$FM_WORK"
    timeout 400 python3 -B tools/e2e/intercom_daemon.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-500 "$FM_WORK/out"; else grep '^FAIL\|NOTE\|info' "$FM_WORK/out" | cut -c1-300; fi
    [ "$code" -eq 0 ] || { tail -15 "$FM_WORK/crew.log" | cut -c1-300; echo "FAIL intercom_daemon run $n"; exit 1; }
    rm -rf "$FM_WORK"; n=$((n + 1)); pactl unload-module module-null-sink; pactl load-module module-null-sink sink_name=fm_rest >/dev/null
done
echo "PASS intercom_daemon: ${FM_RUNS:-3} runs in a row"
