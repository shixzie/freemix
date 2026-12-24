#!/bin/sh
# A real SIP phone (baresip) calls the real daemon and joins a real Chromium guest on Program. Loopback.
#   FM_RTC_RUNS (3) times over
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
web_install baresip baresip-core
web_install gcc gcc libc6-dev
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    export FM_WORK="$root/phone-$n"
    mkdir -p "$FM_WORK"
    timeout 200 python3 -B tools/e2e/rtc_phone.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-500 "$FM_WORK/out"; else grep '^PASS\|NOTE\|info' "$FM_WORK/out"; fi
    [ "$code" -eq 0 ] || { tail -n 8 "$FM_WORK/phone.log" | cut -c1-300; for f in "$FM_WORK"/*.call; do tail -n 12 "$f" | cut -c1-200; done; echo "FAIL phone run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS rtc_phone: ${FM_RTC_RUNS:-3} runs in a row"
