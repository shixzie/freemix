#!/bin/sh
# Stopping a daemon that Studio started, with real processes: freemix-rejoin-probe is Studio's own launch
# and supervision (supervise_launch) without a window. The window closes, Studio gets a signal, the daemon
# freezes or dies meanwhile: Studio ends, the daemon ends, no child stays, the recordings are whole.
# Not covered, because Studio's window does not link on Linux: AppKit's own way of quitting.
# Needs freemixd, freemix-rejoin-probe and freemix-cli in $FM_BIN, ffmpeg and ffprobe. Linux only.
# STUDIO_STOP_RUNS (20) runs for each cell, STUDIO_STOP_JOBS (4) at once.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
for name in freemixd freemix-rejoin-probe freemix-cli; do need_binary "$name"; done
python3 -B tools/e2e/studio_stop.py "$FM_BIN" "$FM_WORK" "${STUDIO_STOP_RUNS:-20}" "${STUDIO_STOP_JOBS:-4}" || fail "a daemon under Studio stops"
pass "a daemon under Studio stops"
