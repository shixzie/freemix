#!/bin/sh
# From mouth to ear (AU-008): how late the operator is at the loudspeaker of a capture node, of the listening page and of a
# guest, and at a telephone. One show in the real daemon, every word measured in all four places at once.
# FM_RUNS (3) times over, FM_WORDS (25) words each. Limits in ms for the medians: FM_MOST="node page guest phone".
# Needs freemixd, freemix-cli and freemix-capture-node in $FM_BIN, chromium, ffmpeg, pulseaudio, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli freemix-capture-node; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
web_install pulseaudio pulseaudio
web_install parec pulseaudio-utils
root="$FM_WORK"
# Only what this run started: another run may use the same programs at the same time.
trap 'for own in "pulseaudio .*$root/" "freemixd serve .*$root/" "freemix-capture-node relay .*$root/" "$root/.*\.profile"; do pkill -KILL -f -- "$own" 2>/dev/null || true; done' EXIT
export PYTHONPATH=tools/e2e
export XDG_RUNTIME_DIR="$FM_WORK/run" PULSE_SERVER="unix:$FM_WORK/run/pulse/native"; mkdir -p -m 700 "$XDG_RUNTIME_DIR/pulse"
PACAT=$(readlink -f "$(command -v pacat)"); export PACAT
n=1
while [ "$n" -le "${FM_RUNS:-3}" ]; do
    rm -f "$root/run/pulse/native"
    HOME="$root/run" pulseaudio -n --daemonize=no --exit-idle-time=-1 --disable-shm=yes --log-target=file:"$root/pulse.log" \
        -L "module-native-protocol-unix auth-anonymous=1 socket=$root/run/pulse/native" -L "module-null-sink sink_name=fm_rest" >/dev/null 2>&1 &
    i=0; until pactl info >/dev/null 2>&1; do i=$((i + 1)); [ "$i" -lt 100 ] || { cat "$root/pulse.log"; echo "FAIL no sound server"; exit 1; }; sleep 0.1; done
    export FM_WORK="$root/delay-$n" FM_TABLE="$root/table"; mkdir -p "$FM_WORK"
    timeout --foreground 300 python3 -B tools/e2e/talk_delay.py run >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$code" -eq 0 ]; then grep '^PASS\|^  ' "$FM_WORK/out" | cut -c1-300; else cut -c1-500 "$FM_WORK/out"; for f in "$FM_WORK"/*.log; do echo "--- $f"; tail -n 8 "$f" | cut -c1-300; done; echo "FAIL talk_delay run $n"; exit 1; fi
    rm -rf "$FM_WORK"; n=$((n + 1)); pkill -KILL -f -- "pulseaudio .*$root/"; sleep 0.5
done
FM_WORK="$root" python3 -B tools/e2e/talk_delay.py judge "$FM_TABLE" ${FM_MOST:-}
