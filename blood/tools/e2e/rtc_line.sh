#!/bin/sh
# A guest's line that becomes narrow, wide again, and loses packets, during a call. See rtc_line.py.
#   FM_RTC_RUNS (3) times over. Needs root, iptables and /dev/net/tun.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
web_install ip iproute2
web_install iptables iptables
web_install conntrack conntrack
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    export FM_WORK="$root/line-$n"
    mkdir -p "$FM_WORK"
    timeout 280 python3 -B tools/e2e/rtc_line.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    cut -c1-600 "$FM_WORK/out"
    [ "$code" -eq 0 ] || { tail -8 "$FM_WORK/line.log" | cut -c1-300; echo "FAIL rtc_line run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS rtc_line: ${FM_RTC_RUNS:-3} runs in a row"
