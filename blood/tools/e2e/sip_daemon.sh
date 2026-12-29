#!/bin/sh
# Real telephones (baresip, linphonec, also behind kamailio) in the real daemon's show. Needs root, for a link that loses packets.
#   FM_SIP_RUNS (3) times over; FM_SIP_STORIES: which ones, of `calls opus dial lossy keys flood party`, and `eight`, which measures
. tools/e2e/web_lib.sh
want_root "for networks of its own and a link that loses packets"
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install ffmpeg ffmpeg
web_install baresip baresip-core
web_install linphonec linphone-cli
web_install kamailio kamailio
web_install gcc gcc libc6-dev
web_install chromium chromium
web_install certutil libnss3-tools
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_SIP_RUNS:-3}" ]; do
    export FM_WORK="$root/sip-$n"
    mkdir -p "$FM_WORK"
    timeout --foreground 800 python3 -B tools/e2e/sip_daemon.py ${FM_SIP_STORIES:-} >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-700 "$FM_WORK/out"; else grep '^PASS\|^info' "$FM_WORK/out"; fi
    [ "$code" -eq 0 ] || { for f in "$FM_WORK"/*.log "$FM_WORK"/logs/*.log; do echo "--- $f"; tail -n 9 "$f" | cut -c1-220; done; echo "FAIL sip_daemon run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS sip_daemon: ${FM_SIP_RUNS:-3} runs in a row"
