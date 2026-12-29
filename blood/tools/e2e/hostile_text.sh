#!/bin/sh
# Text with characters of several bytes where it is cut or lowercased: one daemon for each case, which must outlive it.
. tools/e2e/lib.sh
need curl python3 ps timeout
need_binary freemix-cli
need_binary freemixd
pick_ports
make_tokens
export ADMIN VIEWER FM_BIN PYTHONDONTWRITEBYTECODE=1
start_daemon
stop_daemon TERM
python3 - "$BUNDLE/project.json" <<'PY'
import copy, json, sys
d = json.load(open(sys.argv[1], encoding="utf-8")); p = d["project"]
row, strip = p["inputs"][0], p["input_audio_strips"][0]
p["inputs"].append(dict(copy.deepcopy(row), id={"value": 90}, name="List", kind={"Media": {"asset_uri": "asset://a.mp4", "playback": {}}}))
p["input_audio_strips"].append(dict(copy.deepcopy(strip), input={"value": 90}))
p["media_lists"] = [{"input": {"value": 90}, "list": {"items": [{"id": 1, "asset_uri": "asset://a.mp4"}]}}]
json.dump(d, open(sys.argv[1], "w", encoding="utf-8"), ensure_ascii=False)
PY
cp -R "$BUNDLE" "$FM_WORK/first.freemix"
set -- $(python3 -c '
import socket
held = [socket.socket() for _ in range(3)]
for s in held: s.bind(("127.0.0.1", 0))
print(*[s.getsockname()[1] for s in held])')
VMIX=$1 STATUS=$2 LINES_PORT=$3 BROKEN=0
for kind in ${HOSTILE_CASES:-header-status header-vmix vmix-path vmix-effect playlist-sound playlist-path playlist-title drawing-sound drawing-colour drawing-long drawing-filter}; do
    rm -rf "$BUNDLE"; cp -R "$FM_WORK/first.freemix" "$BUNDLE"; : >"$LOG"
    HOME="$FM_WORK/home" FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" FREEMIX_ADMIN_TOKEN="$ADMIN" \
        "$FM_BIN/freemixd" serve "$BUNDLE" --sim --port "$HTTP_PORT" --control-listen "$CONTROL" --vmix-http-listen "127.0.0.1:$VMIX" --status-listen "127.0.0.1:$STATUS" --vmix-listen "127.0.0.1:$LINES_PORT" >>"$LOG" 2>&1 &
    DAEMON=$!
    tries=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        tries=$((tries + 1)); [ "$tries" -lt 100 ] || fail "$kind: the daemon was not ready"; sleep 0.2
    done
    code=0
    timeout --foreground 60 python3 tools/e2e/hostile_text.py "$kind" "$CONTROL_PORT" "$DAEMON" "$VMIX" "$STATUS" "$LINES_PORT" "$HTTP_PORT" || code=$?
    if [ "$code" -ne 0 ]; then
        BROKEN=$((BROKEN + 1))
        kill -TERM "$DAEMON" 2>/dev/null || true
        ended=0; wait "$DAEMON" || ended=$?
        echo "  daemon exit $ended: $(grep -a 'blood trap' "$LOG" | head -n 1 | cut -c1-200)"
        DAEMON=""
    else
        stop_daemon TERM
        [ "$STOPPED" -eq 0 ] || fail "$kind: the daemon stops cleanly (got $STOPPED)"
    fi
done
[ "$BROKEN" -eq 0 ] || { echo "FAIL $BROKEN cases"; exit 1; }
pass "hostile text"
