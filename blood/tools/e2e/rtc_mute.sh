#!/bin/sh
# How long a guest hears the studio after the producer took the return sound away, at the browser's real sound output.
#   FM_RTC_RUNS (3) times over, FM_RTC_ROUNDS (8) mutes each; FM_RTC_MUTE_MS (150; 0 only prints) is what is allowed.
# Needs freemixd and freemix-cli in $FM_BIN, chromium, ffmpeg, pulseaudio, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install pulseaudio pulseaudio
web_install parec pulseaudio-utils
trap 'pkill -KILL -x pulseaudio 2>/dev/null || true; pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true' EXIT
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    export FM_WORK="$root/mute-$n"
    mkdir -p "$FM_WORK"
    timeout 200 python3 -B tools/e2e/rtc_mute.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    pkill -KILL -x pulseaudio 2>/dev/null || true
    cut -c1-500 "$FM_WORK/out"
    [ "$code" -eq 0 ] || { tail -15 "$FM_WORK/mute.log" | cut -c1-300; echo "FAIL rtc_mute run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS rtc_mute: ${FM_RTC_RUNS:-3} runs in a row"
