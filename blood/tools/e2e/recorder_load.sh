#!/bin/sh
# Recordings under load, with real daemons, x264 and ffprobe. Every tick of the
# show must be in the file: pictures may repeat when the machine cannot keep up,
# but time and sound never go missing. Needs 16 cores or more for the healthy case.
#   LOAD_RUNS=24        recordings per crowded case
#   LOAD_CASES=...      healthy crowded4 crowded10 both starved
#   LOAD_BIN=...        another freemixd
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe taskset
python3 -I tools/e2e/recorder_load.py "${LOAD_BIN:-$FM_BIN/freemixd}" "$FM_WORK" "${LOAD_RUNS:-24}" \
    ${LOAD_CASES:-healthy crowded4 crowded10 both starved} || fail "recordings under load"
pass "recordings under load"
