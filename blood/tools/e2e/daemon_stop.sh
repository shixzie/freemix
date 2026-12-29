#!/bin/sh
# Every way of asking the daemon to stop, many times over: no hang, exit 0,
# finished recordings, no child left. Needs freemixd, ffmpeg and ffprobe; also
# tries freemix-capture-node, freemix-dsp-host and freemix-plugin-host if built.
# STOP_RUNS (50) runs for each cell, STOP_JOBS (8) at once, STOP_BIN another daemon. STOP_MODES="recording" and
# STOP_CASES="double,TERM" pick single cells. A child that is there two seconds after the daemon
# fails its run, and so does a guard, which removes what a child leaves, or anything else after four. What is there is followed
# until STOP_FOLLOW_S (30) seconds after the daemon, to tell a slow one from one that stays. When a busy computer let a look come so
# late that nobody knows whether a child was there after two seconds, and nothing failed, it ends with NO VERDICT and 75, no pass.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
code=0; python3 tools/e2e/daemon_stop.py "$FM_BIN" "$FM_WORK" "${STOP_BIN:-$FM_BIN/freemixd}" "${STOP_RUNS:-50}" "${STOP_JOBS:-8}" || code=$?
[ "$code" -ne 75 ] || exit 75
[ "$code" -eq 0 ] || fail "the daemon stops"
pass "the daemon stops"
