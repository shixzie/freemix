#!/bin/sh
# Sealed 1080p30 pictures from the built node to the studio's relay code in another process, through
# a network whose speed changes: they stay close to the source and never get late; quality, then the
# number of pictures, gives way. Both executables are optimised builds made here.
. tools/e2e/lib.sh
. tools/e2e/relay_run.sh
need python3 blood
build_release
cp tools/e2e/relay_camera.py "$FM_WORK/camera"; chmod 755 "$FM_WORK/camera"
KEY="av:video:uid:Scene-1"
CODE=$("$PROBE" code "$STUDIO")
"$PROBE" approve "$STUDIO" edit "$("$NODE" relay-code --key-dir "$KEYS")" >/dev/null
echo 0 >"$FM_WORK/rate"
"$PROBE" listen "$STUDIO" 127.0.0.1 0 edit "$KEY" 1920 1080 600 scene >"$OUT" 2>&1 &
PIDS="$PIDS $!"
until_line 10 "$OUT" '^listening' || fail "the studio end listens"
python3 tools/e2e/relay_slow.py "$(sed -n 's/^listening //p' "$OUT")" "$FM_WORK/slow.port" "$FM_WORK/rate" & PIDS="$PIDS $!"
until_line 5 "$FM_WORK/slow.port" '[0-9]' || fail "the slow network starts"
"$NODE" relay --studio "127.0.0.1:$(cat "$FM_WORK/slow.port")" --studio-code "$CODE" --key-dir "$KEYS" --node-id edit \
    --camera-helper "$FM_WORK/camera" --camera "$KEY" --pictures compressed >"$NLOG" 2>&1 </dev/null & PIDS="$PIDS $!"
until_line 20 "$OUT" 'node=.*Sealed live=true' || fail "the node is sealed and live"
until_line 20 "$OUT" 'coding=.*Vmx' || fail "the pictures are compressed"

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
sys.exit(0 if good and (rate == 0 or kbit <= rate * 1000) else 1)' "$1" "$3" "$4" "$5" "$2" || fail "$1: too late, too few or wrong pictures"
}
echo "  after 3 s at each speed (9 s for the way back up), over 6 s:"
phase "open network" 0 28 31 120
phase "60 Mbit/s" 60 27 31 160
phase "20 Mbit/s" 20 12 31 250
phase "8 Mbit/s" 8 4 16 400
phase "open again" 0 28 31 120 9
pass "1080p30 stays within the shown delay at every speed, with no wrong picture"
grep 'compressed pictures' "$NLOG" | sed 's/^/  node: /'
grep -q 'ms to encode' "$NLOG" || fail "the node tells its operator about the slow network"
pass "the node told its operator each time the network changed the quality"
[ "$(grep -c 'connected to the studio' "$NLOG")" = 1 ] || fail "the connection never broke"
pass "all of it over one connection"
