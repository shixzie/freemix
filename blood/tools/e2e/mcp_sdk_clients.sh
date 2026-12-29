#!/bin/sh
# `freemix-cli mcp` driven by the official MCP clients against a real daemon:
# the TypeScript SDK in both of its lines, the Python SDK and the Inspector.
# Every version is pinned. tools/ci/peers.sh fetches them, with a newer Node for the Inspector than Debian has; MCP_SDK_DIR
# names another folder that holds them.
. tools/e2e/lib.sh
need curl python3 ps
command -v node >/dev/null || lacks_packages nodejs
need_binary freemix-cli
need_binary freemixd
D=${MCP_SDK_DIR:-$FM_PEERS/mcp}
TS1=1.32.3 TS2=2.6.0 PY=2.4.1 INSPECTOR=2.20.0 NODE=24.24.0
[ -f "$D/ready-$TS1-$TS2-$PY-$INSPECTOR-$NODE" ] || lacks_peer mcp "the MCP clients in $D"
cp -R "$D" "$FM_WORK/sdk"
D=$FM_WORK/sdk
# Node looks for packages beside the program.
cp tools/e2e/mcp_sdk_client.mjs "$D/js/"

pick_ports
make_tokens
start_daemon
export FREEMIX_CONTROL_TOKEN="$ADMIN"
CLI=$FM_BIN/freemix-cli
for pair in 'v1 legacy' 'v2 auto' 'v2 legacy' 'v2 2026-07-28'; do
    # shellcheck disable=SC2086
    node "$D/js/mcp_sdk_client.mjs" "$CLI" "$CONTROL" $pair || fail "TypeScript SDK $pair"
done
for mode in auto legacy 2026-07-28; do
    PYTHONPATH="$D/py" python3 -u tools/e2e/mcp_sdk_client.py "$CLI" "$CONTROL" "$mode" || fail "Python SDK $mode"
done

# The Inspector keeps its files below HOME, and what it keeps is its own affair.
KEPT="$FM_WORK/inspector-home"; mkdir "$KEPT"
inspect() { # ERA NAME WANTED ARGS...
    era=$1 name=$2 want=$3; shift 3
    HOME="$KEPT" timeout --foreground 60 "$D/node" "$D/inspector/node_modules/@modelcontextprotocol/inspector/clients/launcher/build/index.js" \
        --cli "$CLI" mcp --control "$CONTROL" -e "FREEMIX_CONTROL_TOKEN=$ADMIN" --protocol-era "$era" "$@" >"$FM_WORK/inspector.out" 2>"$FM_WORK/inspector.err" || true
    grep -qF -- "$want" "$FM_WORK/inspector.out" || { head -c 1500 "$FM_WORK/inspector.out"; head -c 1500 "$FM_WORK/inspector.err"; fail "Inspector $era $name"; }
}
for era in legacy modern; do
    inspect $era 'lists the tools' '"execute"' --method tools/list
    inspect $era 'calls a tool' '"revision"' --method tools/call --tool-name execute --tool-arg 'code=await tools.show.get({})'
    inspect $era 'runs a program' '"result"' --method tools/call --tool-name execute --tool-arg 'code=return 1;'
    inspect $era 'lists the resources' 'freemix://errors' --method resources/list
    inspect $era 'lists the templates' 'freemix://titles/{title}/preview' --method resources/templates/list
    inspect $era 'reads a resource' 'outcome_unknown' --method resources/read --uri freemix://errors
    inspect $era 'lists the prompts' '"prompts"' --method prompts/list
    echo "PASS Inspector $era"
done
rm -rf "$KEPT"
unset FREEMIX_CONTROL_TOKEN
stop_daemon TERM
[ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly (got $STOPPED)"
no_secrets "no token reaches a log"
pass "official MCP clients: TypeScript $TS1 and $TS2, Python $PY, Inspector $INSPECTOR"
