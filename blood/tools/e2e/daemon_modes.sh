#!/bin/sh
# The daemon really serving with one launch option at a time, then stopping.
# With freemix-capture-node built, a node also connects over the sealed relay.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemixd
make_tokens
export HOME="$FM_WORK/home"
mkdir -p "$HOME" "$FM_WORK/exports"
NODE=""

# serve NAME ARGS...: starts the daemon on a new bundle and waits for its status.
serve() {
    name=$1; shift
    BUNDLE="$FM_WORK/$name.freemix"; LOG="$FM_WORK/$name.log"
    HTTP_PORT=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
    FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" \
        "$FM_BIN/freemixd" serve "$BUNDLE" --port "$HTTP_PORT" "$@" >"$LOG" 2>&1 &
    DAEMON=$!
    tries=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        case "$(ps -o stat= -p "$DAEMON" 2>/dev/null || true)" in ''|Z*) fail "$name: the daemon ended before it was ready" ;; esac
        tries=$((tries + 1)); [ "$tries" -lt 150 ] || fail "$name: not ready within 30 seconds"
        sleep 0.2
    done
    [ "$(api not-a-token GET /api/status)" = 401 ] || fail "$name: a wrong token is refused"
}
ends() {
    stop_daemon TERM
    [ "$STOPPED" -eq 0 ] || fail "$name: stops with exit 0 (got $STOPPED)"
    pass "$name: serves and stops"
}

serve plain; ends
serve native --native-media; ends
# Restart this show with two saved displays fed by the same Program frame.
# The right panel's grid is inset, so its corner is black instead of white.
python3 - "$BUNDLE/project.json" <<'P'
import json, sys
with open(sys.argv[1]) as f:
    doc = json.load(f)
show = doc["project"]
show["settings"]["video"]["dims"] = dict(width=320, height=180)
points = [dict(x=x, y=y) for y in (0, 180) for x in (16, 304)]
mapping = dict(width=320, height=180, test_grid=True,
               slices=[dict(columns=2, rows=2, points=points, turns=0, flip_x=False, flip_y=False)])
show["display_outputs"] = [
    dict(slot=1, config=dict(display={"Id": {"id": "left"}}, source="Program")),
    dict(slot=2, config=dict(display={"Id": {"id": "right"}}, source="Program", projection=mapping)),
]
with open(sys.argv[1], "w") as f:
    json.dump(doc, f)
P
printf 'id=left\tmode=320x180@60\nid=right\tmode=320x180@60\tx=320\n' >"$FM_WORK/screens.tsv"
serve native --native-media --diagnostic-display-inventory "$FM_WORK/screens.tsv"
panels_ready() {
    [ "$(api "$VIEWER" GET /api/media/status)" = 200 ] && python3 - "$FM_WORK/body" "$1" <<'P'
import json, sys
with open(sys.argv[1]) as f:
    rows = json.load(f).get("displays", [])
samples = {r["slot"]: r.get("sample") for r in rows if r["health"] == "Live" and r["frames"] > 0}
left, right = samples.get(1), samples.get(2)
if not left or not right:
    sys.exit(1)
if sys.argv[2] == "grid":
    ok = left["center_rgb"] != 0xff6020 and right["center_rgb"] == 0xff6020 and right["corner_rgb"] == 0
else:
    ok = left["center_rgb"] == right["center_rgb"] and left["corner_rgb"] != 0xffff00 and right["corner_rgb"] == 0xffff00
sys.exit(0 if ok else 1)
P
}
wait_panels() {
    tries=0
    until panels_ready "$1"; do
        tries=$((tries + 1)); [ "$tries" -lt 50 ] || fail "display: $1 did not stay on the selected panel"
        sleep 0.05
    done
}
wait_panels grid
pass "projection: two saved panels resume, only the selected one shows a warped grid"
ends
python3 - "$BUNDLE/project.json" <<'P'
import json, sys
with open(sys.argv[1]) as f:
    doc = json.load(f)
show = doc["project"]
show["safe_area_guides"] = dict(title=False, custom=[dict(x=0, y=0, width=1000, height=1000)])
right = next(d for d in show["display_outputs"] if d["slot"] == 2)["config"]
del right["projection"]
right["show_guides"] = True
with open(sys.argv[1], "w") as f:
    json.dump(doc, f)
P
serve native --native-media --diagnostic-display-inventory "$FM_WORK/screens.tsv"
wait_panels guides
pass "display guides: only the selected copy of Program shows the custom outline"
ends
printf 'id=left\tmode=1280x720@60\n' >"$FM_WORK/screens.tsv"
serve screens --native-media --diagnostic-display-inventory "$FM_WORK/screens.tsv" --display-output 'display=id:left,source=program'; ends
serve replay --native-media --allow-replay 1 --replay-dir "$FM_WORK/replay" --replay-export-dir "$FM_WORK/exports" --replay-max-mib 512; ends
pick_ports; serve omt --native-media --omt-output "1=127.0.0.1:$CONTROL_PORT"; ends

# An address on this machine where nothing listens: the reader keeps trying.
pick_ports
cat >"$FM_WORK/social.json" <<J
{"version":1,"sources":[{"id":"chat","irc":{"url":"wss://127.0.0.1:$CONTROL_PORT/","channel":"#show","nick":"freemix"}}]}
J
pick_ports
export FREEMIX_ADMIN_TOKEN="$ADMIN"
serve social --native-media --control-listen "$CONTROL" --social "$FM_WORK/social.json"; ends
unset FREEMIX_ADMIN_TOKEN

STUDIO="$FM_WORK/studio"
CODE=$("$FM_BIN/freemixd" relay code --dir "$STUDIO") || fail "relay: the studio has a code"
if [ -x "$FM_BIN/freemix-capture-node" ]; then
    MINE=$("$FM_BIN/freemix-capture-node" relay-code --key-dir "$FM_WORK/node") || fail "relay: the node has a code"
    "$FM_BIN/freemixd" relay approve --dir "$STUDIO" --node-id edit --code "$MINE" --sources camera >/dev/null || fail "relay: approve a node"
fi
pick_ports; RELAY_PORT=$CONTROL_PORT
echo "{\"version\":1,\"listen\":\"127.0.0.1\",\"port\":$RELAY_PORT,\"sealed\":\"$STUDIO\"}" >"$FM_WORK/relay.json"
# The first input of a new show becomes the node's camera.
serve relay; ends >/dev/null
python3 - "$BUNDLE/project.json" >"$FM_WORK/input" <<'P'
import json, sys
def rows(o):
    if isinstance(o, dict):
        if isinstance(o.get("inputs"), list) and o["inputs"] and "kind" in o["inputs"][0]: return o["inputs"]
        o = list(o.values())
    for v in o if isinstance(o, list) else []:
        found = rows(v)
        if found: return found
d = json.load(open(sys.argv[1]))
row = rows(d)[0]
row["kind"] = {"Device": {"stable_key": "relay:edit:av:video:uid:Synthetic-1", "capture": {"width": 640, "height": 360, "frame_rate": {"num": 30, "den": 1}}}}
json.dump(d, open(sys.argv[1], "w"))
print(row["id"]["value"] if isinstance(row["id"], dict) else row["id"])
P
serve relay --native-media --capture-relay "$FM_WORK/relay.json" --allow-capture "$(cat "$FM_WORK/input")"
python3 -c 'import socket,sys; socket.create_connection(("127.0.0.1", int(sys.argv[1])), 2).close()' "$RELAY_PORT" || fail "relay: the relay port is open"
if [ -x "$FM_BIN/freemix-capture-node" ]; then
    cp tools/e2e/relay_camera.py "$FM_WORK/camera"; chmod 755 "$FM_WORK/camera"
    "$FM_BIN/freemix-capture-node" relay --studio "127.0.0.1:$RELAY_PORT" --studio-code "$CODE" --key-dir "$FM_WORK/node" --node-id edit \
        --camera-helper "$FM_WORK/camera" --camera av:video:uid:Synthetic-1 >"$FM_WORK/node.log" 2>&1 </dev/null &
    NODE=$!
    tries=0
    until python3 - "$RELAY_PORT" "$NODE" <<'P'
import glob, os, sys
port, pid = "%04X" % int(sys.argv[1]), sys.argv[2]
mine = {os.readlink(f) for f in glob.glob("/proc/%s/fd/*" % pid) if os.path.exists(f) or os.path.islink(f)}
rows = [l.split() for l in open("/proc/net/tcp")][1:]
sys.exit(0 if any(r[2].endswith(":" + port) and r[3] == "01" and "socket:[%s]" % r[9] in mine for r in rows) else 1)
P
    do tries=$((tries + 1)); [ "$tries" -lt 50 ] || { cat "$FM_WORK/node.log" >&2; fail "relay: an approved node connects"; }; sleep 0.2; done
    pass "relay: an approved node connects"
    sleep 3
    grep -q 'is on air' "$FM_WORK/node.log" || fail "relay: the node's camera goes on air"
    if grep -qE 'retrying|invalid' "$FM_WORK/node.log"; then cat "$FM_WORK/node.log" >&2; fail "relay: the camera stays on air"; fi
    pass "relay: the node's camera stays on air"
fi
ends
if [ -n "$NODE" ]; then
    kill -TERM "$NODE"; code=0; wait "$NODE" || code=$?
    tail -n 4 "$FM_WORK/node.log"
    [ "$code" -eq 0 ] || fail "relay: the node stops with exit 0 (got $code)"
    pass "relay: the node stops after the studio has gone"
fi
no_secrets "no token reaches a log or a bundle"
