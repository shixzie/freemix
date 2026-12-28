#!/bin/sh
# A show that is killed and launched again with the same command, five times. It records Program, one camera
# by itself, one as it comes, one that an encoder publishes, and a fill with its key; it stores replay, and streams plain HLS and an adaptive ladder that viewers
# watch all the while. No file may be lost, changed or refused, and no viewer may have to come back.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
#   RESTART_ROUNDS=3   RESTART_KILLS=5
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
i=0
while [ "$i" -lt "${RESTART_ROUNDS:-3}" ]; do
    i=$((i + 1))
    python3 -B -u tools/e2e/restart_daemon.py "$FM_WORK/round$i" "${RESTART_KILLS:-5}" || fail "restart with the same command, round $i"
    pass "restart with the same command, round $i: every file whole, unchanged and listed, every viewer still watching"
done
