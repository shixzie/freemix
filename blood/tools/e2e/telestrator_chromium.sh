#!/bin/sh
# Devices that draw at once on /draw in a real headless Chromium, served by freemix-tele-probe over loopback.
#   telestrator_chromium.sh     three runs, then the renderer's cost; FM_WEB_RUNS changes the runs
# Needs freemix-tele-probe in $FM_BIN, chromium and python3. Pens, fingers and pressure are synthesized by the browser.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
. tools/e2e/present.sh
for tool in chromium python3; do command -v "$tool" >/dev/null || { echo "FAIL $tool is missing"; exit 1; }; done
python3 -B tools/e2e/chromium_start.py --place || exit 77
probe="$FM_BIN/freemix-tele-probe"
[ -x "$probe" ] || { echo "FAIL freemix-tele-probe is not built"; exit 1; }
trap 'end_own "$FM_WORK" freemix-tele-probe; pkill -KILL -f "$FM_WORK/run-.*\.profile" 2>/dev/null || true' EXIT
trap 'exit 1' INT TERM
runs="${FM_WEB_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    # The first run shows every check, the others only their verdict and what failed.
    if FM_WORK="$FM_WORK/run-$n" timeout --foreground 280 python3 -B tools/e2e/telestrator_chromium.py >"$FM_WORK/run-$n.out" 2>&1; then
        if [ "$n" -eq 1 ]; then cat "$FM_WORK/run-$n.out"; else grep '^PASS' "$FM_WORK/run-$n.out"; fi
    else
        cat "$FM_WORK/run-$n.out"
        tail -5 "$FM_WORK/run-$n"/*.err 2>/dev/null || true
        echo "FAIL telestrator_chromium run $n"
        exit 1
    fi
    n=$((n + 1))
done
"$probe" --bench
echo "PASS telestrator_chromium: $runs runs in a row"
