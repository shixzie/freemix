#!/bin/sh
# Intercom channels in the real daemon (AU-008): who hears whom, how late, and what a page and a return feed get.
# Real headless Chromium guests over WebRTC, set up through freemix-cli. FM_RUNS (3) times over.
# Needs freemixd and freemix-cli in $FM_BIN, chromium, ffmpeg, python3 and certutil.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
trap 'pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true' EXIT
export PYTHONPATH=tools/e2e
root="$FM_WORK"; n=1
while [ "$n" -le "${FM_RUNS:-3}" ]; do
    export FM_WORK="$root/intercom-$n"; mkdir -p "$FM_WORK"
    timeout 280 python3 -B tools/e2e/intercom_daemon.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-500 "$FM_WORK/out"; else grep '^FAIL\|NOTE\|info' "$FM_WORK/out" | cut -c1-300; fi
    [ "$code" -eq 0 ] || { tail -15 "$FM_WORK/crew.log" | cut -c1-300; echo "FAIL intercom_daemon run $n"; exit 1; }
    rm -rf "$FM_WORK"; n=$((n + 1))
done
echo "PASS intercom_daemon: ${FM_RUNS:-3} runs in a row"
