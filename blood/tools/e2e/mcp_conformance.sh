#!/bin/sh
# `freemix-cli mcp` against an independent client: both protocol versions, broken
# framing, the whole catalogue, Code Mode limits, progress and cancellation.
# MCP_OFFLINE=1 leaves out the part that needs freemixd.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemix-cli
pick_ports
make_tokens

conformance() {
    FREEMIX_CONTROL_TOKEN="$OPERATOR" FM_EDITOR_TOKEN="$ADMIN" python3 -u tools/e2e/mcp_conformance.py "$FM_BIN/freemix-cli" "$CONTROL" "$1" || fail "conformance $1"
}

conformance offline
[ "${MCP_OFFLINE:-0}" = 1 ] && exit 0
need_binary freemixd
start_daemon
conformance live
stop_daemon TERM
[ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly after the conformance run (got $STOPPED)"
if grep -rqF typed-marker-7f3a "$FM_WORK"/*.log; then fail "typed text reached a log"; fi
pass "no typed text reaches a log"
no_secrets "no token reaches a log"
