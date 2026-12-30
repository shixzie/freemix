#!/bin/sh
# freemix-sip-probe against baresip, linphonec, kamailio, sipsak and sipp. Needs root, for a link that loses packets.
#   FM_SIP_RUNS (3) times over; FM_SIP_STORIES: which ones, as `baresip lossy load:300`
. tools/e2e/web_lib.sh
want_root "for networks of its own and a link that loses packets"
[ -x "$FM_BIN/freemix-sip-probe" ] || { echo "FAIL freemix-sip-probe is not built"; exit 1; }
web_install baresip baresip-core
web_install linphonec linphone-cli
web_install kamailio kamailio
web_install sipp sip-tester
web_install sipsak sipsak
web_install gcc gcc libc6-dev
export PYTHONPATH=tools/e2e
root="$FM_WORK"
trap 'end_own "$root" freemix-sip-probe' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
n=1
while [ "$n" -le "${FM_SIP_RUNS:-3}" ]; do
    export FM_WORK="$root/sip-$n"
    mkdir -p "$FM_WORK"
    timeout --foreground 800 python3 -B tools/e2e/sip_interop.py ${FM_SIP_STORIES:-} >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-900 "$FM_WORK/out"; else grep '^PASS\|^info' "$FM_WORK/out"; fi
    [ "$code" -eq 0 ] || { echo "FAIL sip_interop run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS sip_interop: ${FM_SIP_RUNS:-3} runs in a row"
