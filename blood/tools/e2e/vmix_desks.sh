#!/bin/sh
# The vMix functions that need devices, over vMix TCP at the real freemixd: replay, live delay, ISO, PTZ, web
# pages and data rows. Cameras are H.264 over RTMP through a real server, with the frame number in the picture.
# Pages are drawn by Chromium. The PTZ camera is simulated: a VISCA-over-IP peer on UDP that notes what it is told.
# Needs root (to become an ordinary user, whom Chromium gives a sandbox), freemixd, freemix-cli and freemix-browser
# in $FM_BIN, and mediamtx of tools/ci/peers.sh. FM_VMIX_RUNS says how often in a row, three times by default.
# Outside its work folder it changes a folder in /tmp and the user fmvmix, and puts it back at its end.
. tools/e2e/lib.sh
. tools/e2e/vmix_lib.sh
for name in freemixd freemix-cli freemix-browser; do need_binary "$name"; done
need_tools python3 curl ffmpeg ffprobe chromium setpriv
. tools/e2e/url_server.sh
USER_NAME=fmvmix
ROOM="$(mktemp -d /tmp/fmvmix.XXXXXX)"
leave() {
    code=$?
    trap - EXIT INT TERM
    pkill -KILL -u "$USER_NAME" 2>/dev/null || true
    [ "$code" -eq 0 ] || cp "$ROOM"/run*/*.log "$FM_WORK"/ 2>/dev/null || true
    rm -rf "$ROOM"
    give_back
    exit "$code"
}
trap leave EXIT
borrow_user "$USER_NAME" -m
mkdir -p "$ROOM/bin" "$ROOM/tools/e2e"
cp "$FM_BIN/freemixd" "$FM_BIN/freemix-cli" "$FM_BIN/freemix-browser" "$ROOM/bin/"
cp tools/e2e/vmix_desks.py tools/e2e/vmix_client.py tools/e2e/replay_export.py tools/e2e/url_lib.py "$ROOM/tools/e2e/"
chmod -R a+rX "$ROOM"
runs="${FM_VMIX_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    echo "--- run $n"
    mkdir "$ROOM/run$n"
    cp -R "$FM_WORK/mediamtx" "$ROOM/run$n/"
    chown -R "$USER_NAME" "$ROOM/run$n"
    (cd "$ROOM" && setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --clear-groups env HOME="$ROOM/run$n" FM_BIN="$ROOM/bin" FM_WORK="$ROOM/run$n" \
        timeout --foreground 700 python3 -B -u tools/e2e/vmix_desks.py) || fail "vmix_desks, run $n"
    n=$((n + 1))
done
echo "PASS vmix_desks: $runs runs in a row"
