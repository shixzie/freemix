# Sourced by web_NAME_chromium.sh from blood/: runs web_NAME_chromium.py several times in a row.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
name=$(basename "$0" .sh)
for tool in chromium python3; do command -v "$tool" >/dev/null || { echo "FAIL $tool is missing"; exit 1; }; done
[ -x "$FM_BIN/freemix-web-probe" ] || { echo "FAIL freemix-web-probe is not built"; exit 1; }
trap 'pkill -KILL -f "$FM_BIN/freemix-web-probe" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/run-.*\.profile" 2>/dev/null || true' EXIT
trap 'exit 1' INT TERM
chromium --version
runs="${FM_WEB_RUNS:-5}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    # The first run shows every check, the others only their verdict and what failed.
    if FM_WORK="$FM_WORK/run-$n" timeout 280 python3 -B "tools/e2e/$name.py" >"$FM_WORK/run-$n.out" 2>&1; then
        if [ "$n" -eq 1 ]; then cat "$FM_WORK/run-$n.out"; else grep '^PASS' "$FM_WORK/run-$n.out"; fi
    else
        cat "$FM_WORK/run-$n.out"
        tail -5 "$FM_WORK/run-$n"/*.err 2>/dev/null || true
        echo "FAIL $name run $n"
        exit 1
    fi
    n=$((n + 1))
done
echo "PASS $name: $runs runs in a row"
