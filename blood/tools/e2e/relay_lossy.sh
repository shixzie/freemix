#!/bin/sh
# Sealed 1080p30 pictures over a long way that loses packets and delays them unevenly: 80 and 150 ms there and back,
# up to 20 ms more or less each way, 1 and 3 % lost both ways. Real packets are lost between two network namespaces,
# so this is the system's own TCP. Without loss the pictures must stay whole in number. With loss TCP carries only 1 or
# 2 Mbit/s here, less than a picture a second at times: those figures are printed, no picture may be wrong, and the
# link must recover by itself when the loss ends. Both executables are made here. Linux, as root.
#   RELAY_TRIPS="80 150"  RELAY_LOSSES="0 1 3 0"  RELAY_JITTER=20  RELAY_SECONDS=20
# In a network of its own: the firewall of this computer would drop what comes in from the far end.
. tools/e2e/present.sh
want_root "for networks of its own and a link that loses packets"
[ "${1:-}" = inside ] || exec unshare -n -m sh "$0" inside
ip link set lo up
. tools/e2e/lib.sh
. tools/e2e/relay_run.sh
need python3 blood ip ss
build_release
cp tools/e2e/relay_camera.py "$FM_WORK/camera"; chmod 755 "$FM_WORK/camera"
KEY="av:video:uid:Scene-1"
FAR="fmfar$$"
JITTER="${RELAY_JITTER:-20}"
LOST=0
ip netns add "$FAR"
trap 'code=$?; ip netns delete "$FAR" 2>/dev/null || true; set +e; (exit $code); finish' EXIT
rss() { sed -n 's/^VmRSS:[^0-9]*\([0-9]*\).*/\1/p' "/proc/$1/status"; }
echo "  TCP: $(cat /proc/sys/net/ipv4/tcp_congestion_control)"
for trip in ${RELAY_TRIPS:-80 150}; do
    echo "$((trip / 2)) $JITTER 0" >"$FM_WORK/way"
    : >"$OUT"; : >"$NLOG"; : >"$FM_WORK/way.log"
    python3 tools/e2e/relay_lossy.py "$FAR" "$FM_WORK/way" >"$FM_WORK/way.log" 2>&1 & PIDS="$PIDS $!"
    until_line 10 "$FM_WORK/way.log" '^carrying' || { cat "$FM_WORK/way.log" >&2; fail "the lossy way starts"; }
    CODE=$("$PROBE" code "$STUDIO")
    "$PROBE" approve "$STUDIO" edit "$("$NODE" relay-code --key-dir "$KEYS")" >/dev/null
    "$PROBE" listen "$STUDIO" 10.77.0.1 0 edit "$KEY" 1920 1080 600 scene >"$OUT" 2>&1 & DESK_PID=$!; PIDS="$PIDS $!"
    until_line 10 "$OUT" '^listening' || fail "the studio end listens"
    ip netns exec "$FAR" "$NODE" relay --studio "10.77.0.1:$(sed -n 's/^listening //p' "$OUT")" --studio-code "$CODE" --key-dir "$KEYS" --node-id edit \
        --camera-helper "$FM_WORK/camera" --camera "$KEY" --pictures compressed >"$NLOG" 2>&1 </dev/null & NODE_PID=$!; PIDS="$PIDS $!"
    until_line 20 "$OUT" 'node=.*Sealed live=true' || fail "the node is sealed and live"
    until_line 20 "$OUT" 'coding=.*Vmx' || fail "the pictures are compressed"
    BEFORE=0
    for loss in ${RELAY_LOSSES:-0 1 3 0}; do
        echo "$((trip / 2)) $JITTER $loss" >"$FM_WORK/way"
        # A link that was bad gets its rate back step by step.
        if [ "$loss" = 0 ] && [ "$BEFORE" != 0 ]; then sleep 35; else sleep 15; fi
        BEFORE=$loss
        from=$(($(wc -l <"$OUT") + 1))
        sleep "${RELAY_SECONDS:-20}"
        sent=$(ip netns exec "$FAR" ss -tin state established dst 10.77.0.1 | tr '\n' ' ')
        tail -n "+$from" "$OUT" | python3 -c '
import re, statistics, sys
trip, jitter, loss, ss, node, desk = *map(int, sys.argv[1:4]), *sys.argv[4:]
lines = list(sys.stdin)
rows = [dict(re.findall(r"(\w+)=(\d+)", l)) for l in lines if l.startswith("pictures ")]
get = lambda k: [int(r[k]) for r in rows]
find = lambda p: int((re.findall(p, ss) or [0])[0])
name = "%d ms, %d ms jitter, %d %% lost" % (trip, jitter, loss)
if not rows: sys.exit("  %s: no report at all" % name)
fps, late = statistics.mean(get("fps")), [int(r["delay_ms"]) for r in rows if int(r["fps"])] or [0]
print("  %-32s %4.1f pictures/s, %5.2f Mbit/s, delay middle %d worst %d ms, worst mean error %.2f of 255, spoiled %d, declared lost %d times; TCP window %d packets, node %d MB, studio end %d MB"
      % (name, fps, statistics.mean(get("kbit")) / 1000, statistics.median(late), max(late), max(get("error")) / 100, get("bad")[-1], sum("live=false" in l for l in lines),
         find(r" cwnd:(\d+)"), int(node) // 1024, int(desk) // 1024))
good = get("bad")[-1] == 0 and (loss > 0 or (fps >= 27 and max(late) <= trip / 2 + jitter + 160))
if not good: print("  ^ not good enough")
sys.exit(0 if good else 1)' "$trip" "$JITTER" "$loss" "$sent" "$(rss "$NODE_PID")" "$(rss "$DESK_PID")" || LOST=1
    done
    grep "compressed pictures\|closed" "$NLOG" | tail -n 2 | sed 's/^/    /'
    echo "  the node connected $(grep -c 'connected to the studio' "$NLOG") times"
    stop_all
done
[ "$LOST" = 0 ] || fail "pictures were wrong, or too few or too late without loss"
pass "1080p30 over a long way that loses packets"
