#!/bin/sh
# Guests on other networks: the real daemon and a real Chromium behind routers of their own, made of
# Linux network namespaces, with coturn between them. See rtc_nat.py for the map.
#   FM_RTC_RUNS (3) times over; FM_RTC_STORIES picks stories. Needs root, iptables and coturn.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
web_install ip iproute2
web_install iptables iptables
web_install conntrack conntrack
web_install turnserver coturn
web_install openssl openssl
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    for story in ${FM_RTC_STORIES:-forwarded stun symmetric relay tcp https moved loss}; do
        export FM_WORK="$root/$story-$n"
        mkdir -p "$FM_WORK"
        timeout 200 python3 -B tools/e2e/rtc_nat.py "$story" >"$FM_WORK/out" 2>&1 && code=0 || code=$?
        if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-500 "$FM_WORK/out"; else grep '^PASS\|NOTE\|info' "$FM_WORK/out"; fi
        [ "$code" -eq 0 ] || { tail -8 "$FM_WORK/$story.log" | cut -c1-300; tail -12 "$FM_WORK/turn.log" | cut -c1-200; echo "FAIL $story run $n"; exit 1; }
        rm -rf "$FM_WORK"
    done
    n=$((n + 1))
done
echo "PASS rtc_nat: ${FM_RTC_RUNS:-3} runs in a row"
