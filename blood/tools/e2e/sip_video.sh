#!/bin/sh
# Video telephones in the real daemon's show: baresip with a file for its camera, and one by hand whose pictures FFmpeg makes and records.
# Needs root, for a link that loses packets. FM_SIP_RUNS (3) times over; FM_SIP_STORIES: which ones, of `faces out safe change small loss`
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install ffmpeg ffmpeg
web_install baresip baresip-core
web_install gcc gcc libc6-dev
[ -e /usr/lib/baresip/modules/avformat.so ] || apt-get install -y -q baresip-ffmpeg >/dev/null 2>&1 || true
[ -e /usr/lib/baresip/modules/avformat.so ] || { echo "FAIL baresip-ffmpeg is not there"; exit 1; }
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_SIP_RUNS:-3}" ]; do
    export FM_WORK="$root/vid-$n"
    mkdir -p "$FM_WORK"
    timeout 500 python3 -B tools/e2e/sip_video.py ${FM_SIP_STORIES:-} >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-700 "$FM_WORK/out"; else grep '^PASS\|^info' "$FM_WORK/out"; fi
    [ "$code" -eq 0 ] || { for f in "$FM_WORK"/*.log "$FM_WORK"/logs/*.log; do echo "--- $f"; tail -n 25 "$f" | cut -c1-220; done; echo "FAIL sip_video run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS sip_video: ${FM_SIP_RUNS:-3} runs in a row"
