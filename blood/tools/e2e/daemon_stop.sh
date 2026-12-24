#!/bin/sh
# Every way of asking the daemon to stop, many times over: no hang, exit 0,
# finished recordings, no child left. Needs freemixd, ffmpeg and ffprobe; also
# tries freemix-capture-node, freemix-dsp-host and freemix-plugin-host if built.
# STOP_RUNS (50) runs for each cell, STOP_JOBS (8) at once, STOP_BIN another daemon.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
python3 tools/e2e/daemon_stop.py "$FM_BIN" "$FM_WORK" "${STOP_BIN:-$FM_BIN/freemixd}" "${STOP_RUNS:-50}" "${STOP_JOBS:-8}" || fail "the daemon stops"
pass "the daemon stops"
