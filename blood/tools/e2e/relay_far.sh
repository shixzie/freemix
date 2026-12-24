#!/bin/sh
# Sealed 1080p30 pictures over a long way: 80 and 150 ms there and back, as between continents. Distance alone
# must not lower the quality or the number of pictures; a slow link at that distance still does, without queues.
# The delay shown is that of the picture at the studio, so half the way is in it. Both executables are made here.
. tools/e2e/lib.sh
. tools/e2e/relay_run.sh
need python3 blood
build_release
cp tools/e2e/relay_camera.py "$FM_WORK/camera"; chmod 755 "$FM_WORK/camera"
KEY="av:video:uid:Scene-1"
# phase NAME MBITS LEAST_FPS MOST_FPS MOST_DELAY_MS [SECONDS]: some seconds to adapt (3), then 6 are measured.
phase() {
    echo "$2" >"$FM_WORK/rate"
    sleep "${6:-3}"
    from=$(($(wc -l <"$OUT") + 1))
    sleep 6
    tail -n "+$from" "$OUT" | python3 -c '
import re, statistics, sys
name, least, most, late, rate = sys.argv[1], *map(float, sys.argv[2:])
rows = [dict(re.findall(r"(\w+)=(\d+)", l)) for l in sys.stdin if l.startswith("pictures ")]
get = lambda k: [int(r[k]) for r in rows]
fps, kbit = statistics.mean(get("fps")), statistics.mean(get("kbit"))
print("  %-16s %5.1f pictures/s, %6.1f Mbit/s, %5.0f KB each, worst delay %3d ms, worst mean error %.2f of 255"
      % (name, fps, kbit / 1000, kbit / 8 / max(fps, .1), max(get("delay_ms")), max(get("error")) / 100))
good = len(rows) > 8 and least <= fps <= most and max(get("delay_ms")) <= late and get("bad")[-1] == 0
sys.exit(0 if good and (rate == 0 or kbit <= rate * 1000) else 1)' "$1" "$3" "$4" "$5" "$2" || { [ -n "${RELAY_SOFT:-}" ] && echo "  ^ not good enough"; } || fail "$1: too late, too few or wrong pictures"
}

# far TRIP_MS. An open network may add half the way to the delay. A full one may add the whole way: the node hears of a
# queue one trip after it made it.
far() {
    echo "  $1 ms there and back, 8 s after each change, over 6 s:"
    : >"$OUT"; : >"$NLOG"; rm -f "$FM_WORK/slow.port"
    CODE=$("$PROBE" code "$STUDIO")
    "$PROBE" approve "$STUDIO" edit "$("$NODE" relay-code --key-dir "$KEYS")" >/dev/null
    echo 0 >"$FM_WORK/rate"
    "$PROBE" listen "$STUDIO" 127.0.0.1 0 edit "$KEY" 1920 1080 600 scene >"$OUT" 2>&1 &
    PIDS="$PIDS $!"
    until_line 10 "$OUT" '^listening' || fail "the studio end listens"
    python3 tools/e2e/relay_slow.py "$(sed -n 's/^listening //p' "$OUT")" "$FM_WORK/slow.port" "$FM_WORK/rate" "$(($1 / 2))" & PIDS="$PIDS $!"
    until_line 5 "$FM_WORK/slow.port" '[0-9]' || fail "the slow network starts"
    "$NODE" relay --studio "127.0.0.1:$(cat "$FM_WORK/slow.port")" --studio-code "$CODE" --key-dir "$KEYS" --node-id edit \
        --camera-helper "$FM_WORK/camera" --camera "$KEY" --pictures compressed >"$NLOG" 2>&1 </dev/null & PIDS="$PIDS $!"
    until_line 20 "$OUT" 'node=.*Sealed live=true' || fail "the node is sealed and live"
    until_line 20 "$OUT" 'coding=.*Vmx' || fail "the pictures are compressed"

    phase "open network" 0 28 31 $((120 + $1 / 2)) 8
    phase "60 Mbit/s" 60 26 31 $((180 + $1)) 8
    phase "20 Mbit/s" 20 11 31 $((270 + $1)) 8
    phase "open again" 0 28 31 $((120 + $1 / 2)) 14
    [ "$(grep -c 'connected to the studio' "$NLOG")" = 1 ] || fail "the connection never broke"
    stop_all
    pass "1080p30 over $1 ms there and back"
}
for trip in ${RELAY_TRIPS:-80 150}; do far "$trip"; done
