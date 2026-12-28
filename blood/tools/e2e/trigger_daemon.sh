#!/bin/sh
# IN-027. A cue and a script would take each other forever if either wake
# lost the triggering chain. Drive the built daemon through its HTTP controls.
. tools/e2e/lib.sh
need python3 curl ps
need_binary freemixd
need_binary freemix-cli
make_tokens
pick_ports
"$FM_BIN/freemix-cli" new "$BUNDLE" >/dev/null
python3 - "$BUNDLE/project.json" "$FM_WORK/rules.json" <<'PY'
import json, pathlib, sys
path, rules = map(pathlib.Path, sys.argv[1:])
doc = json.loads(path.read_text())
project = doc["project"]
project["main_mix"] = dict(desired_program=dict(value=1), desired_preview=dict(value=2))
project["cue_lists"] = [dict(id=1, name="Return", cues=[dict(id=1, name="Return after wait", actions=[
    {"Wait": {"frames": 20}}, {"Fade": {"input": {"Fixed": {"input": {"value": 1}}}, "duration_frames": 5}}
])])]
project["scripts"] = [dict(id=1, name="Next after wait", source="needs switch, wait\nwait 20\ncut 2\n")]
project["shortcuts"] = [
    dict(id=1, name="Run script", action={"Script": {"script": 1}}),
    dict(id=2, name="Run cue", action={"Cue": {"list": 1, "operation": {"Go": {"cue": 1}}}})
]
path.write_text(json.dumps(doc))
rules.write_text(json.dumps({"rules": [dict(id=i, input=i, event="TransitionIn", shortcut=i) for i in (1, 2)]}))
PY
start_daemon --input-triggers "$FM_WORK/rules.json"
case "$(api "$VIEWER" POST /api/switch/cut '{"idempotency_key":"viewer-cut"}')" in
    401|403) pass "a viewer cannot start the cycle" ;;
    *) fail "expected refusal of the viewer cut" ;;
esac
for run in 1 2; do
    [ "$(api "$OPERATOR" POST /api/switch/cut "{\"idempotency_key\":\"trigger-$run\"}")" = 200 ] || fail "operator cut $run"
    VIEWER="$VIEWER" python3 - "$HTTP_PORT" <<'PY'
import http.client, json, os, sys, time
expected = [2, 1, 2, 1, 2, 1]  # operator, first rule, then four descendants
seen, last_revision, settled = [], None, None
deadline = time.monotonic() + 18
while time.monotonic() < deadline:
    conn = http.client.HTTPConnection("127.0.0.1", int(sys.argv[1]), timeout=2)
    conn.request("GET", "/api/status", headers={"Authorization": "Bearer " + os.environ["VIEWER"]})
    result = conn.getresponse()
    status = json.loads(result.read())
    conn.close()
    program, revision = status["desired_program"], status["revision"]
    if not seen or seen[-1] != program:
        seen.append(program)
        if seen != expected[:len(seen)]:
            raise SystemExit(f"FAIL unexpected Program order {seen}")
    if seen == expected:
        if settled is None:
            settled, last_revision = time.monotonic(), revision
        if revision != last_revision:
            raise SystemExit(f"FAIL the cycle continued at revision {revision}")
        if time.monotonic() - settled >= 2.5:
            print(f"PASS Program {seen} then no more commits after revision {revision}")
            break
    time.sleep(0.08)
else:
    raise SystemExit(f"FAIL timed out after Program {seen}")
PY
done
stop_daemon TERM
[ "$STOPPED" = 0 ] || fail "daemon exit $STOPPED"
no_secrets "trigger test tokens stayed out of the project and log"
