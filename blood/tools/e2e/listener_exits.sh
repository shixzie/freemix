#!/bin/sh
# Every way out of serve_listeners in apps/freemixd/main.blood, with the real daemon: a normal stop, SIGTERM
# with clients and a recording, and each listener that finds its port taken. What had opened by then is closed:
# clients see the end, no child stays, the recording is whole, the project opens again on the same ports.
# Needs freemixd, ffmpeg and ffprobe. EXIT_RUNS (3) runs for each case. Linux only.
# Not covered: a control surface that cannot open. A trap ends the process; there is nothing to unwind.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
python3 -I tools/e2e/listener_exits.py "$FM_BIN/freemixd" "$FM_WORK" "${EXIT_RUNS:-3}" || fail "what the listeners opened is closed on every way out"
pass "what the listeners opened is closed on every way out"
