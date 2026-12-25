#!/bin/sh
# The studio's return in real Chromium guests of the real daemon: rate, size, bitrate, delay and cost with 0, 1, 4 and 8.
#   FM_RTC_RUNS (3) times over; FM_RTC_CANVAS (1920x1080), FM_RTC_FPS (30), FM_RTC_COUNTS ("0 1 4 8")
#   FM_RTC_JUDGE=0 only prints. Numbers count from an optimised daemon on a machine with nothing else to do.
# Needs freemixd and freemix-cli in $FM_BIN, chromium, ffmpeg, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
trap 'pkill -KILL -x pulseaudio 2>/dev/null || true; pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true' EXIT
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
export PYTHONPATH=tools/e2e
export FM_RTC_CANVAS="${FM_RTC_CANVAS:-1920x1080}" FM_RTC_FPS="${FM_RTC_FPS:-30}"
echo "info $(nproc) processors, $(sed -n 's/^model name[^:]*: //p' /proc/cpuinfo | head -1)"
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    export FM_WORK="$root/return-$n"
    mkdir -p "$FM_WORK"
    timeout 400 python3 -B tools/e2e/rtc_return.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    cut -c1-600 "$FM_WORK/out"
    [ "$code" -eq 0 ] || { tail -15 "$FM_WORK/return.log" | cut -c1-300; echo "FAIL rtc_return run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS rtc_return: ${FM_RTC_RUNS:-3} runs in a row"
