#!/bin/sh
# The built capture node against the studio's relay code in another process:
# pairing, sealed pictures, outsiders, a tampered link and revocation.
# Needs freemix-capture-node and freemix-relay-probe in $FM_BIN, python3 and openssl 3.
. tools/e2e/lib.sh
need python3 openssl timeout
need_binary freemix-capture-node
need_binary freemix-relay-probe
NODE="$FM_BIN/freemix-capture-node"
PROBE="$FM_BIN/freemix-relay-probe"
KEY="av:video:uid:Synthetic-1"
. tools/e2e/relay_run.sh
cp tools/e2e/relay_camera.py "$FM_WORK/camera"
chmod 755 "$FM_WORK/camera"
good() { sed -n 's/^pictures good=\([0-9]*\) .*/\1/p' "$OUT" | tail -n 1 | grep . || echo 0; }
# more N SECONDS: N more intact pictures arrive.
more() {
    goal=$(($(good) + $1)); tries=$(($2 * 10))
    until [ "$(good)" -ge "$goal" ]; do
        tries=$((tries - 1)); [ "$tries" -gt 0 ] || return 1
        sleep 0.1
    done
}
start_probe() { # IP WIDTH HEIGHT SECONDS
    : >"$OUT"
    "$PROBE" listen "$STUDIO" "$1" 0 edit "$KEY" "$2" "$3" "$4" >"$OUT" 2>&1 &
    PROBE_PID=$!; PIDS="$PIDS $PROBE_PID"
    until_line 10 "$OUT" '^listening' || fail "the studio end listens on $1"
    PORT=$(sed -n 's/^listening //p' "$OUT")
}
start_node() { # IP PORT CODE
    : >"$NLOG"
    "$NODE" relay --studio "$1:$2" --studio-code "$3" --key-dir "$KEYS" --node-id edit \
        --camera-helper "$FM_WORK/camera" --camera "$KEY" --pictures raw >"$NLOG" 2>&1 </dev/null &
    NODE_PID=$!; PIDS="$PIDS $NODE_PID"
}

CODE=$("$PROBE" code "$STUDIO")
MINE=$("$NODE" relay-code --key-dir "$KEYS")
[ "$CODE" = "$("$PROBE" code "$STUDIO")" ] && [ "$MINE" != "$CODE" ] || fail "each end has one lasting key"
modes=$(stat -c %a "$STUDIO" "$STUDIO/relay-key" "$KEYS" "$KEYS/relay-key" | tr '\n' ' ')
[ "$modes" = "700 600 700 600 " ] || fail "keys are private (got $modes)"
pass "each end makes one key, in a 700 folder and a 600 file"

code=0
"$NODE" relay --studio 192.0.2.1:9480 --trust-loopback --token-file /nowhere --node-id edit \
    --camera-helper "$FM_WORK/camera" --camera "$KEY" >/dev/null 2>"$FM_WORK/clear.txt" </dev/null || code=$?
[ "$code" -eq 2 ] && grep -q 'without --studio-code only loopback' "$FM_WORK/clear.txt" || fail "no address off loopback without a seal"
pass "without a studio code the node refuses any address off loopback"

start_probe 127.0.0.1 640 360 240
python3 tools/e2e/relay_proxy.py "$PORT" "$FM_WORK/proxy.port" "$FM_WORK/wire" "$FM_WORK/flip" &
PIDS="$PIDS $!"
until_line 5 "$FM_WORK/proxy.port" '[0-9]' || fail "the proxy starts"
start_node 127.0.0.1 "$(cat "$FM_WORK/proxy.port")" "$CODE"
until_line 15 "$NLOG" 'has not approved this machine' || fail "an unknown node is told to wait"
until_line 5 "$OUT" 'last=.*Waiting' || fail "the studio reports the unknown node"
tries=100
until [ "$("$PROBE" waiting "$STUDIO")" = "$MINE" ]; do tries=$((tries - 1)); [ "$tries" -gt 0 ] || fail "the studio lists the waiting code"; sleep 0.05; done
grep -q 'live=true' "$OUT" && fail "an unknown node sent media"
pass "an unknown node is refused, sends nothing and is listed by its own code"

"$PROBE" approve "$STUDIO" edit "$MINE" >/dev/null
until_line 20 "$OUT" 'node=.*Sealed live=true' || fail "an approved node is sealed and live"
more 90 30 || fail "pictures keep coming"
grep -q ' bad=[1-9]' "$OUT" && fail "every picture is intact"
pass "after approval $(good) synthetic 640x360 pictures arrived over 127.0.0.1, every byte checked"

python3 - "$FM_WORK/wire" "$MINE" "$CODE" <<'PY' || fail "nothing readable on the wire"
import sys
wire = open(sys.argv[1], "rb").read()
block = bytes(255 if i % 4 == 3 else (i * 7 + (i >> 8) * 13) & 255 for i in range(65536))
seen = [w for w in (b"edit", b"Synthetic", b'"Hello"', b"screen", block[1024:1056], bytes.fromhex(sys.argv[2].replace("-", ""))) if w in wire]
assert len(wire) > 1 << 20 and not seen, (len(wire), seen)
PY
pass "4 MiB from the wire hold no picture data, node name, message or node key"

before=$(grep -c 'connected to the studio' "$NLOG")
touch "$FM_WORK/flip"
tries=200
until [ "$(grep -c 'connected to the studio' "$NLOG")" -gt "$before" ]; do tries=$((tries - 1)); [ "$tries" -gt 0 ] || fail "the node returns after tampering"; sleep 0.1; done
until_line 5 "$OUT" 'last=.*Protocol' || fail "the studio notices the changed byte"
more 30 20 || fail "pictures resume after tampering"
grep -q ' bad=[1-9]' "$OUT" && fail "a tampered picture was shown"
pass "one changed byte ends the connection; the node proves its key again and pictures resume intact"

# Someone else on the network, with standard TLS.
SHOWN="$FM_WORK/openssl.txt"
{ sleep 1; head -c 96 /dev/urandom; sleep 1; } | timeout --foreground 10 openssl s_client -connect "127.0.0.1:$PORT" -tls1_3 \
    -servername relay.freemix.internal -alpn freemix-relay/1 -showcerts >"$SHOWN" 2>&1 || true
grep -a -q 'TLSv1.3' "$SHOWN" && grep -a -qi 'signature type: ed25519' "$SHOWN" && grep -a -q 'ALPN protocol: freemix-relay/1' "$SHOWN" \
    || { grep -a -i 'tls\|alpn\|sign\|error' "$SHOWN" >&2; fail "openssl completes a TLS 1.3 handshake"; }
grep -a -o 'New, TLSv1.3, Cipher is [A-Z0-9_]*' "$SHOWN" | head -n 1
openssl x509 -in "$SHOWN" -out "$FM_WORK/cert.pem" 2>/dev/null || fail "openssl reads the certificate"
KEYHEX=$(openssl x509 -in "$FM_WORK/cert.pem" -noout -pubkey | openssl pkey -pubin -outform DER | tail -c 32 | od -An -v -tx1 | tr -d ' \n')
[ "$KEYHEX" = "$(printf %s "$CODE" | tr -d -)" ] || fail "the certificate's key is the studio code"
openssl verify -check_ss_sig -CAfile "$FM_WORK/cert.pem" -partial_chain "$FM_WORK/cert.pem" >/dev/null 2>&1 || fail "the certificate's signature is valid"
pass "openssl $(openssl version | cut -d' ' -f2) finds a well-formed TLS 1.3 handshake with the studio code's Ed25519 key"
until_line 5 "$OUT" 'last=.*Stranger' || fail "a forged proof is refused"
pass "an outsider with a forged proof is refused"

timeout --foreground 5 openssl s_client -connect "127.0.0.1:$PORT" -tls1_2 </dev/null >"$FM_WORK/old.txt" 2>&1 && fail "TLS 1.2 is refused"
pass "TLS 1.2 is refused"
refusals() { sed -n 's/.*refusals=//p' "$OUT" | tail -n 1; }
had=$(refusals)
python3 - "$PORT" <<'PY' || fail "a cleartext caller is refused"
import json, socket, sys
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), 5)
s.sendall(b"FMRL" + bytes(36) + json.dumps({"Hello": {"protocol": 2, "token": "0" * 32}}).encode())
s.settimeout(10)
got = b""
try:
    while d := s.recv(4096): got += d
except ConnectionError: pass
# At most a TLS alert, never a relay answer.
sys.exit(0 if len(got) <= 7 and got[:1] in (b"", b"\x15") else 1)
PY
tries=60; until [ "$(refusals)" -gt "$had" ]; do tries=$((tries - 1)); [ "$tries" -gt 0 ] || fail "the cleartext caller is counted"; sleep 0.1; done
pass "a cleartext caller gets no answer and is refused"
more 30 20 || fail "outsiders disturbed the paired node"
pass "the paired node kept sending meanwhile"

"$PROBE" revoke "$STUDIO" edit >/dev/null
T0=$(date +%s%N)
until_line 5 "$OUT" 'node=.*Revoked live=false' || fail "revoking ends the link"
MS=$((($(date +%s%N) - T0) / 1000000))
sleep 1; last=$(good); sleep 2
[ "$(good)" = "$last" ] || fail "a revoked node still sends"
until_line 15 "$NLOG" "ended this machine's pairing" || fail "the node learns that it was revoked"
[ "$MS" -lt 1000 ] || fail "revocation took $MS ms"
pass "revoking closed the running link within $MS ms, and the node stays out"
stop_all

# The node was given another studio's code.
"$PROBE" approve "$STUDIO" edit "$MINE" >/dev/null
start_probe 127.0.0.1 640 360 30
start_node 127.0.0.1 "$PORT" "$MINE"
until_line 15 "$NLOG" 'does not have the key of the studio code' || fail "a studio with another key is refused"
grep -q 'node=.*Sealed' "$OUT" && fail "a studio with another key was accepted"
pass "the node refuses a studio whose key is not the code it was given"
stop_all

# Off loopback: this machine's own network address, else another loopback one.
ADDRESS=$(python3 -c '
import socket
s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
try: s.connect(("192.0.2.1", 9)); print(s.getsockname()[0])
except OSError: print("127.0.0.2")')
start_probe "$ADDRESS" 1920 1080 60
start_node "$ADDRESS" "$PORT" "$CODE"
until_line 20 "$OUT" 'node=.*Sealed live=true' || fail "the node seals to $ADDRESS"
more 60 40 || fail "pictures arrive from $ADDRESS"
grep -q ' bad=[1-9]' "$OUT" && fail "every picture from $ADDRESS is intact"
case "$ADDRESS" in 127.*) where="a second loopback address" ;; *) where="the machine's network address" ;; esac
pass "$(good) pictures of 1920x1080 arrived intact over $where"
tail -n 1 "$OUT"
kill "$PROBE_PID"; wait "$PROBE_PID" 2>/dev/null || true
until_line 10 "$NLOG" 'retrying' || fail "the node notices that the studio is gone"
kill -TERM "$NODE_PID"
code=0; wait "$NODE_PID" || code=$?
[ "$code" -eq 0 ] || fail "the node ends cleanly (got $code)"
pass "the node ends cleanly"

SECRET=$(tail -n 1 "$KEYS/relay-key")
for f in "$NLOG" "$OUT" "$FM_WORK/clear.txt"; do
    if printf '%s\n' "$SECRET" | grep -qF -f - "$f"; then fail "a private key reached a log"; fi
done
pass "no private key reached a log"
