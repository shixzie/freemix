#!/bin/sh
# AU-006. Check an independent FMPI worker's delay and state on Program.
# Lose an unrelated worker ten times while both pilot strips keep playing.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
need_binary freemix-plugin-host
make_tokens
pick_ports
export CONTROL

python3 -I -B tools/e2e/plugin_abi_test.py
python3 -B tools/e2e/plugin_daemon.py setup
HOME="$FM_WORK/home" FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" \
    "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" --control-listen "$CONTROL" --native-media \
    --audio-plugins "$FM_WORK/private/approval.json" --record-program "$FM_WORK/out/take.mp4" \
    --record-wav --record-on-start >"$LOG" 2>&1 &
DAEMON=$!
FREEMIX_CONTROL_TOKEN="$OPERATOR" python3 -B tools/e2e/plugin_daemon.py exercise "$DAEMON" || fail "restart the audio worker"
stop_daemon TERM
[ "$STOPPED" = 0 ] || fail "daemon exit $STOPPED"
python3 -B tools/e2e/plugin_daemon.py check || fail "the recorded plugin chain"
no_secrets "tokens stayed out of the recording and project"
