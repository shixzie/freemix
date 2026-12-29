"""Runs the ten programs of agent-evaluation.md against a real daemon.

The answers in that file belong to the show of its in-memory tests. Here each
expected answer is worked out from single `agent call` reads, without Code Mode.
The show gets the three cues of the document first, written by an agent.

usage: agent_evaluation.py CLI HOST:PORT agent-evaluation.md
"""
import json
import os
import re
import subprocess
import sys
import time

CLI, CONTROL, DOCUMENT = sys.argv[1:]
fails = 0


def run(args, text=None):
    # Only the preparation may edit; the questions run with the operator's token and no grant.
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=os.environ["FM_EDITOR_TOKEN"]) if "--grant" in args else None
    done = subprocess.run([CLI, *args, "--control", CONTROL], input=text or "", capture_output=True, text=True, timeout=60, env=env)
    return done.returncode, json.loads(done.stdout or done.stderr)


def call(method, args=None, *more):
    code, got = run(["agent", "call", method, json.dumps(args or {}), *more])
    if code:
        print("FAIL evaluation: %s: %s" % (method, json.dumps(got)[:600]), file=sys.stderr)
        sys.exit(1)
    return got


def write(method, key, **args):
    s = call("show.get")
    return call(method, dict(args, project=s["project"], log=s["log"], revision=s["revision"], retryKey=key), "--project", s["project"], "--grant", "edit,switch")


def settled():
    """The show once nothing has changed it for a second. After a launch, data feeds still write into their titles."""
    seen, since, end = call("show.get"), time.monotonic(), time.monotonic() + 30
    while time.monotonic() - since < 1:
        if time.monotonic() > end:
            sys.exit("FAIL evaluation: the show does not come to rest")
        time.sleep(0.1)
        now = call("show.get")
        if now["revision"] != seen["revision"]:
            since = time.monotonic()
        seen = now
    return seen


show = settled()
inputs = call("inputs.list", {"limit": 64})["items"]
print("the real show: %d inputs, revision %s, %d cue lists" % (len(inputs), show["revision"], len(call("cues.list")["lists"])))
title = "90"
write("designs.create", "ev.title", title=title, name="Name strap", preset="lower_third", width=1920, height=1080)
field = call("designs.fields", {"title": title, "at": call("show.get")["revision"]}, "--project", show["project"], "--grant", "graphics-read")
field = next(v for v in field.values() if isinstance(v, list))[0]["field"]
write("cuesheets.create", "ev.cues", list="1", name="Opener", cues=[
    {"cue": "1", "name": "A", "autoFollow": False, "steps": [{"kind": "cut"}]},
    {"cue": "2", "name": "B", "autoFollow": False, "steps": [{"kind": "wait", "frames": 90}, {"kind": "cut"}]},
    {"cue": "3", "name": "C", "autoFollow": False, "steps": [{"kind": "title_text", "input": title, "field": field, "text": "typed-marker-7f3a"}]}])

show, inputs = settled(), call("inputs.list", {"limit": 64})["items"]
by = {i["id"]: i for i in inputs}
lists, sheet = call("cues.list")["lists"], call("cues.get", {"list": "1"})
iso, mixes, overlays = call("iso.status"), call("mixes.list")["items"], call("overlays.list")["items"]
mixer, outputs = call("mixer.get"), call("outputs.get")
sources, mappings = call("feeds.sources")["sources"], call("feeds.mappings")["mappings"]
lane = iso["lanes"][0] if iso["lanes"] else None
standby = next(l for l in lists if l["standby"] is not None)["standby"]
edit = next(c for c in sheet["cues"] if c["needs"]["edit"])
shown = {o["source"] for o in overlays if o["active"]}
used = {m[k] for m in mixes for k in ("program", "preview")} | {o["source"] for o in overlays} | {q for o in overlays for q in o["queue"]} | {l["input"] for l in iso["lanes"]}
last = call("inputs.list", {"limit": 3, "offset": 3})
want = {
    1: "%s replaces %s" % (by[show["preview"]]["name"], by[show["program"]]["name"]),
    2: "Cue %s: %s" % (standby, by[show["preview"]]["name"]),
    3: [edit["cue"], "+".join(edit["steps"])],
    4: None if not iso["lanes"] else [by[lane["input"]]["name"], "program" if lane["input"] == show["program"] else "preview" if lane["input"] == show["preview"] else "idle", lane["state"]],
    5: sum(1 for t in mixer["strips"] if not t["muted"] and t["follow_video"] and t["input"] != show["program"] and t["input"] not in shown),
    6: [sum(r["requested"] for r in outputs["recorders"]), sum(r["state"] is not None for r in outputs["recorders"]), iso["state"]],
    7: [i["name"] for i in inputs if i["id"] not in used],
    8: show["revision"],
    9: [f["source"] for f in sources if f["status"] == "fresh" and f["source"] not in {m["source"] for m in mappings}],
    10: None if last["next"] is not None else [last["items"][-1]["name"], next(t["gain_millidb"] for t in mixer["strips"] if t["input"] == last["items"][-1]["id"])],
}
text = open(DOCUMENT, encoding="utf-8").read()
parts = re.findall(r"^### (\d+)\. (.*?)\n(.*?)(?=^### |^## )", text, re.S | re.M)
if [int(p[0]) for p in parts] != list(range(1, 11)):
    sys.exit("FAIL evaluation: the document does not have ten numbered questions")
for number, name, body in parts:
    number = int(number)
    program = re.search(r"```js\n(.*?)```", body, re.S).group(1)
    stated = json.loads(re.search(r"^Answer: `(.*)` \((\d+) calls\)", body, re.M).group(1))
    calls = int(re.search(r"\((\d+) calls\)", body).group(1))
    code, got = run(["code"], program)
    if want[number] is None:
        # The question has no answer in this show. The program must stop, not make one up.
        good, note = code != 0 and got["code"] == "code_stopped" and got["completed"] == [], "stops with %s: %s" % (got.get("code"), got.get("message"))
    else:
        good = code == 0 and got["result"] == want[number] and int(got["calls"]) == calls and got["completed"] == []
        note = "%s in %s calls" % (json.dumps(got.get("result")), got.get("calls")) if code == 0 else json.dumps(got)[:300]
        if good and got["result"] != stated:
            note += " (the document says %s)" % json.dumps(stated)
    fails += not good
    print("%s evaluation %d, %s: %s%s" % ("PASS" if good else "FAIL", number, name, note, "" if good else ", expected %s" % json.dumps(want[number])))
if call("show.get")["revision"] != show["revision"]:
    sys.exit("FAIL evaluation: a question changed the show")
print("PASS evaluation: no question changed the show" if not fails else "FAIL evaluation: %d of 10" % fails)
sys.exit(1 if fails else 0)
