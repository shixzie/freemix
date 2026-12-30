#!/bin/sh
# Real headless Chromium guests in the real daemon, over its own HTTPS page and WebRTC, loopback only.
#   FM_RTC_RUNS (3) times over; FM_RTC_STORIES (show stuck screen firefox crowd stall) picks stories of rtc_daemon.py.
#   stall takes two minutes and runs once
# Needs freemixd and freemix-cli in $FM_BIN, chromium, ffmpeg, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install pulseaudio pulseaudio
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
export PYTHONPATH=tools/e2e
root="$FM_WORK"
# Without Firefox the other stories are judged, and the end is 77.
stories=${FM_RTC_STORIES:-show stuck screen firefox crowd stall} firefox=1
case " $stories " in *" firefox "*) command -v firefox-esr >/dev/null || { firefox=""; stories=$(echo " $stories " | sed 's/ firefox / /'); } ;; esac
n=1
while [ "$n" -le "${FM_RTC_RUNS:-3}" ]; do
    for story in $stories; do
        [ "$story" != stall ] || [ "$n" -eq 1 ] || continue
        export FM_WORK="$root/$story-$n"
        mkdir -p "$FM_WORK"
        web_story 280 python3 -B tools/e2e/rtc_daemon.py "$story" >"$FM_WORK/out" 2>&1 && code=0 || code=$?
        if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-500 "$FM_WORK/out"; else grep '^PASS\|NOTE\|info' "$FM_WORK/out"; fi
        [ "$code" -eq 0 ] || { echo "FAIL $story run $n"; exit 1; }
        rm -rf "$FM_WORK"
    done
    n=$((n + 1))
done
[ -n "$firefox" ] || { [ -z "$(echo $stories)" ] || echo "PASS the stories without Firefox:$stories, ${FM_RTC_RUNS:-3} runs in a row"; lacks_packages firefox-esr; }
echo "PASS rtc_daemon: ${FM_RTC_RUNS:-3} runs in a row"
