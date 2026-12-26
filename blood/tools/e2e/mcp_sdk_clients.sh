#!/bin/sh
# `freemix-cli mcp` driven by the official MCP clients against a real daemon:
# the TypeScript SDK in both of its lines, the Python SDK and the Inspector.
# Every version is pinned. Nothing but the npm and PyPI registries is reached,
# and no install script runs. The Inspector needs a newer Node than Debian has,
# so that too comes from npm. MCP_SDK_DIR keeps the packages for another run.
. tools/e2e/lib.sh
if ! command -v npm >/dev/null 2>&1 && command -v apt-get >/dev/null 2>&1 && [ "$(id -u)" = 0 ]; then
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends nodejs npm python3-pip; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install nodejs and npm"
fi
need curl python3 ps node npm
need_binary freemix-cli
need_binary freemixd
TS1=1.32.3 TS2=2.6.0 PY=2.4.1 INSPECTOR=2.20.0 NODE=24.24.0
D=${MCP_SDK_DIR:-$FM_WORK/sdk}

if [ ! -f "$D/ready-$TS1-$TS2-$PY-$INSPECTOR-$NODE" ]; then
    rm -rf "$D"; mkdir -p "$D/js" "$D/inspector"
    case "$(uname -sm)" in
        'Linux x86_64') host=node-linux-x64 ;;
        'Linux aarch64') host=node-linux-arm64 ;;
        'Darwin arm64') host=node-darwin-arm64 ;;
        'Darwin x86_64') host=node-darwin-x64 ;;
        *) fail "no pinned Node for $(uname -sm)" ;;
    esac
    fetch() { (cd "$1" && shift && echo '{"private":true}' >package.json && npm install --ignore-scripts --no-audit --no-fund --before=2026-12-20 "$@") >"$FM_WORK/npm.log" 2>&1 || { tail -5 "$FM_WORK/npm.log"; fail "npm could not install $*"; }; }
    fetch "$D/js" "@modelcontextprotocol/sdk@$TS1" "@modelcontextprotocol/client@$TS2"
    fetch "$D/inspector" "@modelcontextprotocol/inspector@$INSPECTOR" "$host@$NODE"
    ln -s "$D/inspector/node_modules/$host/bin/node" "$D/node"
    python3 -m pip install -q --only-binary :all: --target "$D/py" "mcp==$PY" >"$FM_WORK/pip.log" 2>&1 || { tail -5 "$FM_WORK/pip.log"; fail "pip could not install mcp $PY"; }
    : >"$D/ready-$TS1-$TS2-$PY-$INSPECTOR-$NODE"
fi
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
KEPT=$(mktemp -d)
inspect() { # ERA NAME WANTED ARGS...
    era=$1 name=$2 want=$3; shift 3
    HOME="$KEPT" timeout 60 "$D/node" "$D/inspector/node_modules/@modelcontextprotocol/inspector/clients/launcher/build/index.js" \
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
