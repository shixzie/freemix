#!/bin/sh
# Real headless Chromium guests in the real daemon, over its own HTTPS page and WebRTC, loopback only.
#   FM_RTC_RUNS (3) times over; FM_RTC_STORIES (show screen firefox crowd) picks stories of rtc_daemon.py
# Needs freemixd and freemix-cli in $FM_BIN, chromium, ffmpeg, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install firefox-esr firefox-esr
web_install pulseaudio pulseaudio
trap 'pkill -KILL -x pulseaudio 2>/dev/null || true; pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true' EXIT
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    for story in ${FM_RTC_STORIES:-show screen firefox crowd}; do
        export FM_WORK="$root/$story-$n"
        mkdir -p "$FM_WORK"
        timeout 280 python3 -B tools/e2e/rtc_daemon.py "$story" >"$FM_WORK/out" 2>&1 && code=0 || code=$?
        if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-500 "$FM_WORK/out"; else grep '^PASS\|NOTE\|info' "$FM_WORK/out"; fi
        [ "$code" -eq 0 ] || { tail -15 "$FM_WORK/$story.log" | cut -c1-300; echo "FAIL $story run $n"; exit 1; }
        rm -rf "$FM_WORK"
    done
    n=$((n + 1))
done
echo "PASS rtc_daemon: ${FM_RTC_RUNS:-3} runs in a row"
