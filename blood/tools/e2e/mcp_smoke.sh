#!/bin/sh
# `freemix-cli mcp` over real pipes: first without a daemon, then against one.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemix-cli
pick_ports
make_tokens

# mcp PHASE: PHASE is "offline" or "live".
mcp() {
    FREEMIX_CONTROL_TOKEN="$OPERATOR" python3 -u tools/e2e/mcp_client.py "$FM_BIN/freemix-cli" "$CONTROL" "$1" || fail "mcp $1"
}

mcp offline
need_binary freemixd
start_daemon
mcp live
stop_daemon TERM
[ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly after an MCP session (got $STOPPED)"
pass "the daemon stops cleanly after an MCP session"
no_secrets "no token reaches a log"
