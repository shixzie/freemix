#!/bin/sh
# What the real daemon does at the production canvas size, one roadmap row at a time: real files looping, a
# recording and an HLS output running, everything operated through public controls and measured by the
# daemon's own statistics. Prints a line and a PASS or FAIL for each scenario, then the table.
#   PERF_SCENES="base layers" PERF_RATES="1080p30 1080p60" pick (all scenarios, both rates; 720p and 2160p30 exist)
#   PERF_SECONDS (60)  measured seconds of each          PERF_ROUNDS (1)  times over
#   PERF_CPUS (8)      processors that the daemon, its encoders and the sources get
#   PERF_PROFILE=1     also samples the show thread with perf(1); PERF_PROFILE=picture the busiest three
#   PERF_DIR           the folder for the media and the shows, below $FM_WORK if it is not given. One that is kept saves making the media again
#   PERF_DETACH=1      goes on after this script, in PERF_DIR; call again with PERF_POLL=1 to see it
# Needs freemixd and freemix-cli in $FM_BIN (an optimised build, or the numbers mean little), ffmpeg, python3.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe setsid taskset
HOME_OF="${PERF_DIR:-$FM_WORK/perf}"
[ -z "${PERF_DETACH:-}${PERF_POLL:-}" ] || [ -n "${PERF_DIR:-}" ] || fail "PERF_DETACH and PERF_POLL need PERF_DIR"
trust_folder "$HOME_OF"
if [ -n "${PERF_POLL:-}" ]; then
    cat "$HOME_OF/log" 2>/dev/null || true
    [ -e "$HOME_OF/running" ] && kill -0 "$(cat "$HOME_OF/running")" 2>/dev/null && echo "still running" || echo "ended"
    exit 0
fi
need_binary freemixd
need_binary freemix-cli
[ ! -e "$HOME_OF/running" ] || ! kill -0 "$(cat "$HOME_OF/running")" 2>/dev/null || fail "a run goes on in $HOME_OF"
mkdir -p "$HOME_OF/media"
# Two runs in one place delete each other's shows, whether they were detached or not.
command -v flock >/dev/null || fail "flock is missing"
exec 9>"$HOME_OF/lock"
flock -n 9 || fail "another run uses $HOME_OF; wait for it or set PERF_DIR"
rm -rf "$HOME_OF/bin" "$HOME_OF/tools"; mkdir "$HOME_OF/bin" "$HOME_OF/tools"
cp "$FM_BIN/freemixd" "$FM_BIN/freemix-cli" "$HOME_OF/bin/"
cp tools/e2e/perf_*.py tools/e2e/soak_media.py tools/e2e/program_film.py "$HOME_OF/tools/"
[ -z "${PERF_PROFILE:-}" ] || command -v perf >/dev/null || lacks_packages linux-perf
PERF_PROTOCOL_MINOR=$(sed -n 's/^pub const PROTOCOL_MINOR[^=]*= *\([0-9]*\).*/\1/p' pkgs/protocol/*.blood | head -1); export PERF_PROTOCOL_MINOR
cat >"$HOME_OF/run.sh" <<'R'
cd "$1"
python3 -u tools/perf_show.py "$1" >log 2>&1
rm -f running
R
if [ -n "${PERF_DETACH:-}" ]; then
    setsid nohup sh "$HOME_OF/run.sh" "$HOME_OF" >/dev/null 2>&1 </dev/null &
    echo $! >"$HOME_OF/running"
    pass "perf_show started in $HOME_OF"
else
    cd "$HOME_OF"
    python3 -u tools/perf_show.py "$HOME_OF" &
    GUARD=$!
    code=0; wait "$GUARD" || code=$?
    GUARD=""
    [ "$code" -eq 0 ] || fail "perf_show"
    pass "perf_show"
fi
