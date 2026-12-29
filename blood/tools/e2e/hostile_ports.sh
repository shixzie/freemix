#!/bin/sh
# A minute of damaged traffic at each port of real daemons that show and record. Two daemons at once, each with half of the doors.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
command -v ffprobe >/dev/null || { echo "FAIL this script needs ffmpeg"; exit 1; }
export PYTHONDONTWRITEBYTECODE=1
. tools/e2e/present.sh
trap 'end_own "$FM_WORK" freemixd' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
# freemixd refuses the file of its publishers in a folder that others can change. No umask here: the daemon would inherit it.
mkdir -m 700 "$FM_WORK/a" "$FM_WORK/b"
FM_WORK="$FM_WORK/a" timeout --foreground 800 python3 tools/e2e/hostile_ports.py "${HOSTILE_SECONDS:-60}" tls web ws control lan vmix >"$FM_WORK/a.out" 2>&1 & A=$!
FM_WORK="$FM_WORK/b" timeout --foreground 800 python3 tools/e2e/hostile_ports.py "${HOSTILE_SECONDS:-60}" rtc osc omt rtmp vmixhttp status >"$FM_WORK/b.out" 2>&1 & B=$!
code=0 none=0
for half in "$A" "$B"; do
    wait "$half" || case $? in 75) none=75 ;; *) code=1 ;; esac
done
[ "$code" -ne 0 ] || code=$none
cat "$FM_WORK/a.out" "$FM_WORK/b.out"
exit "$code"
