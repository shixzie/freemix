#!/bin/sh
# A title made at runtime stays editable after freemixd restarts. Needs freemixd and freemix-cli in $FM_BIN.
#   FM_TITLE_RUNS (3) times over
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
. tools/e2e/present.sh
root="$FM_WORK"
trap 'end_own "$root" freemixd' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
export PYTHONPATH=tools/e2e
root="$FM_WORK"
n=1
while [ "$n" -le "${FM_TITLE_RUNS:-3}" ]; do
    export FM_WORK="$root/$n"
    mkdir -p "$FM_WORK"
    timeout --foreground 200 python3 -B tools/e2e/title_restart.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    if [ "$n" -eq 1 ] || [ "$code" -ne 0 ]; then cut -c1-700 "$FM_WORK/out"; else grep '^PASS' "$FM_WORK/out"; fi
    [ "$code" -eq 0 ] || { tail -8 "$FM_WORK/restart.err" | cut -c1-300; exit 1; }
    n=$((n + 1))
done
echo "PASS title_restart: ${FM_TITLE_RUNS:-3} runs in a row"
