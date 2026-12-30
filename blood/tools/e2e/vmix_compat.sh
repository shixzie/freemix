#!/bin/sh
# FreeMix's vMix HTTP and TCP listeners against clients that know nothing of
# FreeMix: one in plain Python, and the vMix module of Bitfocus Companion at a fixed
# commit, under a fixed Node, both from tools/ci/peers.sh.
# Needs freemix-vmix-probe in $FM_BIN and python3. Without Companion the first client is judged alone, and the end is 77.
# FM_VMIX_RUNS says how often in a row, three times by default.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
. tools/e2e/vmix_lib.sh
PROBE=""
trap 'if [ -n "$PROBE" ]; then kill -KILL "$PROBE" 2>/dev/null || true; fi' EXIT
trap 'exit 1' INT TERM
[ -x "$FM_BIN/freemix-vmix-probe" ] || fail "freemix-vmix-probe is not built"
need_tools python3
if has_peer companion ok-$MODULE && has_peer node node.tar.xz; then
    need_tools xz
    use_companion
    companion=1
else companion=""; fi

port() { python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])'; }
runs="${FM_VMIX_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    echo "--- run $n"
    tcp=$(port)
    web=$(port)
    "$FM_BIN/freemix-vmix-probe" --tcp-port "$tcp" --http-port "$web" >"$FM_WORK/hello-$n" 2>"$FM_WORK/probe-$n.err" &
    PROBE=$!
    i=0
    until [ -s "$FM_WORK/hello-$n" ]; do
        kill -0 "$PROBE" 2>/dev/null || { cat "$FM_WORK/probe-$n.err"; fail "the probe did not start"; }
        i=$((i + 1))
        [ "$i" -lt 100 ] || fail "the probe says nothing"
        sleep 0.1
    done
    timeout --foreground 150 python3 -I tools/e2e/vmix_client.py "$web" "$tcp" tools/e2e/vmix_functions_29.txt || fail "the Python client, run $n"
    # The places of its last connections are free again.
    sleep 0.3
    if [ -z "$companion" ]; then :
    elif timeout --foreground 60 node tools/e2e/vmix_companion.mjs "$REF/module/dist" "$tcp" >"$FM_WORK/companion-$n" 2>&1; then
        # Without the module's own log.
        grep -E '^(PASS|LATENCY)' "$FM_WORK/companion-$n"
    else
        tail -30 "$FM_WORK/companion-$n"
        fail "the Companion module, run $n"
    fi
    kill -0 "$PROBE" 2>/dev/null || fail "the probe died"
    kill -KILL "$PROBE"
    wait "$PROBE" 2>/dev/null || true
    PROBE=""
    n=$((n + 1))
done
[ -n "$companion" ] || { echo "PASS the Python client alone: $runs runs in a row"; want_peer companion ok-$MODULE; want_peer node node.tar.xz; }
echo "PASS vmix_compat: $runs runs in a row"
