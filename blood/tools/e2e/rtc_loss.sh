#!/bin/sh
# A guest on a line that loses packets, at random and in bursts, and delays them. See rtc_loss.py.
#   FM_RTC_RUNS (3) times over, FM_RTC_WAYS (return camera). FM_RTC_JUDGE=0 only measures.
# Needs root, iptables and the kernel's netem.
# Outside its work folder it changes the kernel's modules (sch_netem), and puts it back at its end.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
web_install ip iproute2
web_install iptables iptables
web_install pulseaudio pulseaudio
web_install parec pulseaudio-utils
trap 'web_cleanup; end_own "$FM_WORK" freemixd ffmpeg; give_back' EXIT
borrow_module sch_netem || true
unshare -n tc qdisc add dev lo root netem delay 1ms || { echo "NEEDS the kernel's netem (module sch_netem)"; exit 77; }
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    for way in ${FM_RTC_WAYS:-return camera}; do
        export FM_WORK="$root/$way-$n"
        mkdir -p "$FM_WORK"
        timeout --foreground 420 python3 -B tools/e2e/rtc_loss.py "$way" >"$FM_WORK/out" 2>&1 && code=0 || code=$?
        cut -c1-600 "$FM_WORK/out"
        [ "$code" -eq 0 ] || { echo "FAIL rtc_loss $way run $n"; exit 1; }
        rm -rf "$FM_WORK"
    done
    n=$((n + 1))
done
echo "PASS rtc_loss: ${FM_RTC_RUNS:-3} runs in a row"
