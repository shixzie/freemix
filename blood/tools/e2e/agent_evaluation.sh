#!/bin/sh
# The ten questions of agent-evaluation.md, put to the real daemon.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemix-cli
need_binary freemixd
pick_ports
make_tokens
start_daemon
FREEMIX_CONTROL_TOKEN="$OPERATOR" FM_EDITOR_TOKEN="$ADMIN" python3 -u tools/e2e/agent_evaluation.py "$FM_BIN/freemix-cli" "$CONTROL" agent-evaluation.md || fail "the evaluation"
stop_daemon TERM
[ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly after the evaluation (got $STOPPED)"
if grep -qF typed-marker-7f3a "$LOG"; then fail "title text reached the log"; fi
no_secrets "no token reaches an answer or a log"
