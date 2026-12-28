#!/bin/sh
# IN-015: a hostile web stream and the daemon's log. One input plays a stream; a second one names forty inner addresses, and
# from then on nobody reads the daemon's standard error, whose pipe is full. The first must play on. Then the pipe is read:
# twenty of the refused addresses stand there, and one line that says that there are more and about which input.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli
need python3 ffmpeg
pick_ports
trap 'pkill -KILL -f "$FM_BIN/freemixd serve $FM_WORK" 2>/dev/null || true' EXIT
code=0
timeout 170 /usr/bin/python3 -B tools/e2e/stream_gate_log.py "$FM_BIN" "$FM_WORK" "$HTTP_PORT" || code=$?
# "NO VERDICT": the daemon or the script itself was starved, and nothing else is wrong. This is no pass.
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "stream_gate_log"
pass "stream_gate_log"
