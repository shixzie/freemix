#!/bin/sh
# A real show on the real daemon for SOAK_SECONDS (600): files, SRT, RTSP with a login, two bad senders,
# a title, a media list, Stingers, replay, a playlist, two recorders and three streams, run by a seeded
# operator through the public commands, then judged. Needs the built freemixd and freemix-cli, 8 cores or
# more. At 720p allow 110 GiB for 10 minutes, 180 for two hours, including SOAK_DISK_FLOOR_GIB (15).
#   SOAK_SECONDS=7200 SOAK_DIR=/root/soak SOAK_DETACH=1   goes on after this script; see soak_poll.sh
#   SOAK_BIN=freemixd-release   another daemon in $FM_BIN        SOAK_SEED=N   another operator
#   SOAK_CLI=freemix-cli-old   the CLI of the same commit
#   SOAK_RESTARTS=4   ends the daemon this often in the middle of the show, by SIGTERM and SIGKILL in turn
#   SOAK_SHOW=fades   little but long crossfades; below 8 minutes nothing is said about growth or drift
#   SOAK_CAMERA=file   input 13 plays the camera's pictures from a file: for a commit that cannot play it
#   SOAK_LABEL="commit abc, --dev"   what the report calls the daemon
#   SOAK_SIZE=480x270   a smaller canvas: a --dev daemon does not play 720p in real time
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe curl setsid
need_ffmpeg srt
need_binary "${SOAK_BIN:-freemixd}"
need_binary "${SOAK_CLI:-freemix-cli}"
SOAK="${SOAK_DIR:-$FM_WORK/soak}"
[ ! -e "$SOAK/running" ] || ! kill -0 "$(cat "$SOAK/running")" 2>/dev/null || fail "a soak runs in $SOAK"
mkdir -p "$SOAK"
[ -z "$(ls -A "$SOAK")" ] || fail "use a fresh SOAK_DIR, results already exist in $SOAK"
mkdir "$SOAK/bin" "$SOAK/tools"
# Its own copies: a new build or upload must not change a run.
cp "$FM_BIN/${SOAK_BIN:-freemixd}" "$SOAK/bin/freemixd"; cp "$FM_BIN/${SOAK_CLI:-freemix-cli}" "$SOAK/bin/freemix-cli"
cp tools/e2e/soak_*.py tools/e2e/url_lib.py "$SOAK/tools/"
( FM_WORK="$SOAK"; . tools/e2e/url_server.sh )
cat >"$SOAK/run.sh" <<'R'
cd "$1"
SOAK_BUILD="$3" python3 -u tools/soak_driver.py "$1/bin" "$1" "$2" >driver.log 2>&1
python3 -u tools/soak_judge.py "$1" >judge.log 2>&1 && echo PASS >verdict || echo FAIL >verdict
rm -f running
R
if [ -n "${SOAK_DETACH:-}" ]; then
    setsid nohup sh "$SOAK/run.sh" "$SOAK" "${SOAK_SECONDS:-600}" "${SOAK_BIN:-freemixd}" >/dev/null 2>&1 </dev/null &
    echo $! >"$SOAK/running"
    # Whoever runs this script may end its process group with it, so wait until the soak has left that.
    tries=0
    until [ -s "$SOAK/events.jsonl" ] && kill -0 "$(cat "$SOAK/running")" 2>/dev/null; do
        tries=$((tries + 1)); [ "$tries" -lt 150 ] || fail "the soak did not start: $(cat "$SOAK/driver.log" 2>&1 | tail -5)"
        sleep 1
    done
    pass "soak started in $SOAK for ${SOAK_SECONDS:-600} s"
else
    sh "$SOAK/run.sh" "$SOAK" "${SOAK_SECONDS:-600}" "${SOAK_BIN:-freemixd}"
    cat "$SOAK/driver.log" "$SOAK/judge.log"
    [ "$(cat "$SOAK/verdict")" = PASS ] || fail "soak_show"
    pass "soak_show"
fi
