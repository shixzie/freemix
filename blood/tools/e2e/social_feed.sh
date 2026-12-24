#!/bin/sh
# Approved messages on titles made in the designer, in the real freemixd: a real IRC server (InspIRCd, over
# secure WebSocket) brings the messages, a moderator approves and hides them, and both ways onto a title are
# judged: a data feed ("social") and the title of the social desk itself.   usage: social_feed.sh [RUNS]
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN. Runs as root on a throwaway machine: it names
# hosts in /etc/hosts, trusts an authority it makes itself and adds an address to the loopback interface.
. tools/e2e/lib.sh
[ "$(id -u)" = 0 ] || fail "this script changes /etc and must run as root on a throwaway machine"
need_binary freemixd
need_binary freemix-cli
need_binary freemix-web-probe
have() { command -v inspircd openssl ip runuser && /usr/bin/python3 -c 'import numpy, PIL'; }
have >/dev/null 2>&1 || {
    { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        inspircd openssl ca-certificates iproute2 python3-numpy python3-pil procps; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; fail "the packages could not be installed"; }
}
have >/dev/null || fail "a program is missing after the installation"
# The daemon reads social messages from public addresses only, and nothing can switch that off.
ADDR=11.22.33.45
ROOTS=/etc/ssl/certs/ca-certificates.crt
SHARED="$(mktemp -d /tmp/social-feed.XXXXXX)"
chmod 755 "$SHARED"
cp /etc/hosts "$FM_WORK/hosts.kept"
cp "$ROOTS" "$FM_WORK/roots.kept"
restore() {
    code=$?
    trap - EXIT INT TERM
    pkill -KILL -f "$SHARED/ircd.conf" 2>/dev/null || true
    pkill -KILL -f "$FM_BIN/freemixd serve $FM_WORK" 2>/dev/null || true
    ip address del "$ADDR/32" dev lo 2>/dev/null || true
    cat "$FM_WORK/hosts.kept" >/etc/hosts
    cat "$FM_WORK/roots.kept" >"$ROOTS"
    rm -rf "$SHARED"
    exit "$code"
}
trap restore EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
ip address add "$ADDR/32" dev lo || fail "the loopback interface takes no second address"
echo "$ADDR wall.example.test" >>/etc/hosts
(
    cd "$SHARED"
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=Social feed" -keyout ca.key -out ca.crt
    openssl req -newkey rsa:2048 -nodes -subj "/CN=wall.example.test" -keyout leaf.key -out leaf.csr
    printf 'subjectAltName=DNS:wall.example.test\nbasicConstraints=CA:FALSE\nextendedKeyUsage=serverAuth\n' >ext
    openssl x509 -req -in leaf.csr -CA ca.crt -CAkey ca.key -CAcreateserial -days 2 -extfile ext -out leaf.crt
) 2>"$FM_WORK/openssl.log" || { cat "$FM_WORK/openssl.log"; fail "no certificate"; }
cat "$SHARED/ca.crt" >>"$ROOTS"
cat >"$SHARED/ircd.conf" <<C
<server name="wall.example.test" description="test" id="1AB" network="Test">
<admin name="t" nick="t" email="t@example.test">
<module name="sha1">
<module name="ssl_gnutls">
<module name="websocket">
<sslprofile name="wall" provider="gnutls" cafile="" certfile="$SHARED/leaf.crt" keyfile="$SHARED/leaf.key">
<websocket defaultmode="text" sendastext="yes" allowmissingorigin="yes">
<wsorigin allow="*">
<bind address="$ADDR" port="6698" type="clients" sslprofile="wall" hook="websocket">
<bind address="127.0.0.1" port="6678" type="clients">
<connect name="main" allow="*" timeout="30" pingfreq="20" localmax="50" globalmax="50" resolvehostnames="no" commandrate="100000" fakelag="no">
<log method="file" type="*" level="normal" target="$SHARED/ircd.log">
<pid file="$SHARED/ircd.pid">
C
chown -R irc "$SHARED"
chmod 600 "$SHARED/leaf.key"
inspircd --version 2>&1 | head -1
runuser -u irc -- "$(command -v inspircd)" --config "$SHARED/ircd.conf" --nofork >"$FM_WORK/ircd.out" 2>&1 &
sleep 2
ss -Hltn 2>/dev/null | grep -q ':6698' || { cat "$FM_WORK/ircd.out" "$SHARED/ircd.log" 2>/dev/null | tail -20; fail "InspIRCd did not start"; }
runs="${1:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    FM_WORK="$FM_WORK/run-$n" timeout 200 /usr/bin/python3 -B tools/e2e/social_feed.py || { tail -15 "$SHARED/ircd.log"; fail "social feed run $n"; }
    pass "social feed run $n of $runs"
    n=$((n + 1))
done
pass "social_feed"
