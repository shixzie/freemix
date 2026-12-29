#!/bin/sh
# What keeps the door of the telephone gateway, at the real daemon: floods against each limit, routers with address
# translation on either side, encrypted calls with baresip and linphonec, and keys that turn up nowhere. Needs root and iptables.
#   FM_SIP_RUNS (3) times over; FM_DOOR_STORIES: which ones, of `limits tolls caller studio encrypted dtls pbx pbx_dtls only renew holds moves timers`,
#   and the slow ones `password` (2 minutes) and `patience` (11 minutes)
. tools/e2e/web_lib.sh
want_root "for networks of its own and a link that loses packets"
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install ffmpeg ffmpeg
web_install baresip baresip-core
web_install linphonec linphone-cli
web_install kamailio kamailio
[ -n "$(find /usr/lib -name tls.so -path '*kamailio*' 2>/dev/null)" ] || lacks_packages kamailio-tls-modules
web_install gcc gcc libc6-dev
web_install ip iproute2
web_install iptables iptables
web_install openssl openssl
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_SIP_RUNS:-3}" ]; do
    export FM_WORK="$root/door-$n"
    mkdir -p "$FM_WORK"
    timeout --foreground 1100 python3 -B tools/e2e/sip_door.py ${FM_DOOR_STORIES:-} >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-700 "$FM_WORK/out"; else grep '^PASS\|^info' "$FM_WORK/out"; fi
    [ "$code" -eq 0 ] || { for f in "$FM_WORK"/*.log "$FM_WORK"/logs/*.log; do echo "--- $f"; tail -n 12 "$f" | cut -c1-260; done; echo "FAIL sip_door run $n"; exit 1; }
    rm -rf "$FM_WORK"
    n=$((n + 1))
done
echo "PASS sip_door: ${FM_SIP_RUNS:-3} runs in a row"
