"""Judges `freemix-cli settings` on closed projects. Run by settings_exchange.sh."""
import base64, copy, hashlib, json, os, secrets, shutil, subprocess, sys

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
SAID = []       # everything any command printed
TITLE = 5       # the lower third of a new show


def passed(text): print("PASS " + text, flush=True)


def expect(good, text):
    if not good:
        print("FAIL " + text, flush=True)
        sys.exit(1)


def cli(*words, code=0):
    done = subprocess.run([BIN + "/freemix-cli", *words], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30,
                          env={"PATH": os.environ["PATH"], "HOME": WORK, "LC_ALL": "C.UTF-8"})
    SAID.append(done.stdout + done.stderr)
    expect(done.returncode == code, "%s: exit %d, not %d: %s%s" % (" ".join(words), done.returncode, code, done.stdout[-900:], done.stderr[-900:]))
    return done.stdout + done.stderr


def settings(show, *words, **more): return cli("settings", show, *words, **more)


def forms(secret):
    """How a careless writer could have spelled it: as it is, in hex (as title text is in a shortcut set) or in base64."""
    raw = secret.encode()
    out = [secret.lower(), raw.hex()]
    for lead in range(3):   # base64 of the same bytes at each of the three places in a group
        text = base64.b64encode(b"\0" * lead + raw).decode()
        out.append(text[4 if lead else 0:len(text) // 4 * 4 - 4].lower())
    return out


def found(secret, text): return any(form in text.lower() for form in forms(secret))


def digests(show):
    """Every file of a project but its lock."""
    out = {}
    for at, _, names in os.walk(show):
        for name in names:
            if name != ".writer.lock": out[os.path.relpath(os.path.join(at, name), show)] = hashlib.sha256(open(os.path.join(at, name), "rb").read()).hexdigest()
    return out


def whole(show): return json.load(open(show + "/project.json"))


def everything(show):
    return "\n".join(open(os.path.join(at, name), errors="replace").read() for at, _, names in os.walk(show) for name in names)


def by_name(show): return {row["name"]: row for row in whole(show)["project"]["shortcuts"]}


def rest(show):
    """The project without its shortcuts."""
    p = whole(show)["project"]
    del p["shortcuts"]
    return p


def key(name, **more): return dict({"key": name, "command": False, "shift": False, "alt": False, "scope": None}, **more)


fixed = lambda n: {"Fixed": {"input": {"value": n}}}
steps = lambda *actions: {"Actions": {"actions": list(actions)}}
take = lambda n: {"Take": {"input": fixed(n)}}


def shortcut(number, name, action, key=None, osc=None, enabled=True):
    return {"id": number, "name": name, "enabled": enabled, "key": key, "osc": osc, "action": action}


def project(name, tag, shortcuts):
    """A show with a secret in every place that has one. Returns its path and the secrets."""
    planted = {}
    def plant(what):
        planted[what] = "%s%s%s" % (tag, what.replace(" ", ""), secrets.token_hex(6))
        return planted[what]
    path = "%s/%s.freemix" % (WORK, name)
    cli("new", path, "--newsroom", "--name", "Show " + plant("show name"))
    w = whole(path)
    p = w["project"]
    p["stream_targets"] = [
        {"id": 1, "name": plant("target name"), "protocol": "Rtmp", "endpoint": "rtmp://%s.example/live" % plant("ingest host"), "backup_endpoint": "rtmp://%s.example/live" % plant("backup host"),
         "key": plant("stream key"), "output": {"value": 1}, "startup": "Stopped", "running": False},
        {"id": 2, "name": "Far", "protocol": "Srt", "endpoint": "srt://203.0.113.9:7000", "backup_endpoint": None, "key": plant("srt stream name"), "output": {"value": 1}, "startup": "Stopped", "running": False,
         "srt_passphrase": plant("srt passphrase")}]
    kinds = {2: {"NetworkStream": {"config": {"url": "srt://%s.example:9000" % plant("source host"), "transport": "Auto", "mode": "Caller", "jitter_ms": 0, "reconnect_attempts": 0, "reconnect_delay_ms": 100,
                                              "timeout_ms": 0, "stream_id": plant("stream id"), "stream_key": None, "passphrase": plant("source password"), "loss_slate": True}}},
             3: {"Media": {"asset_uri": "/srv/%s/opening.mp4" % plant("file path")}}}
    for row in p["inputs"]:
        if row["id"]["value"] in kinds: row["kind"] = kinds[row["id"]["value"]]
        if row["id"]["value"] == 4: row["name"] = plant("input name")
        if row["id"]["value"] == TITLE: row["kind"]["Title"]["title"]["design"]["fields"][0]["value"] = {"Text": {"text": plant("text on the title")}}
    p["scripts"] = [{"id": 1, "name": plant("script name"), "source": 'log "%s"\ncut 2\n' % plant("script text")}]
    p["cue_lists"] = [{"id": 1, "name": plant("list name"), "cues": [{"id": 1, "name": "Open", "actions": [{"TitleText": {"input": fixed(TITLE), "field": 1, "text": plant("cue text")}}]}]}]
    p["shortcuts"] = shortcuts(plant)
    json.dump(w, open(path + "/project.json", "w"))
    cli("preview", path, "4")   # writes the project again, with every value that was left out above
    expect(whole(path)["applied_revision"] == 1, "the project was not saved: %s" % whole(path)["applied_revision"])
    return path, planted


def mine(plant):
    """The show that is exported: nine shortcuts to share and five to keep."""
    return [
        shortcut(1, "Take one", steps(take(1)), key("1")),
        shortcut(2, "Fade two", steps({"Fade": {"input": fixed(2), "duration_frames": 18}}), key("2", shift=True), "fade-two"),
        shortcut(3, "Lower third", steps({"Overlay": {"channel": 2, "input": "Selected"}}, take(4)), key("L", command=True, alt=True)),
        shortcut(4, "Replay clip", steps({"Media": {"input": fixed(3), "operation": {"Seek": {"frame": 250}}}}, {"Media": {"input": fixed(3), "operation": "Play"}}), key("P", scope="media")),
        shortcut(5, "Next cue", {"Cue": {"list": 1, "operation": {"Go": {"cue": None}}}}, key("Space")),
        shortcut(6, "Run it", {"Script": {"script": 1}}, None, "run-it"),
        shortcut(7, "Resting", steps("Cut"), key("X"), None, False),
        shortcut(8, "Desk go", steps(take(3)), None, "desk-go"),
        shortcut(9, "Hard cut", steps("Cut"), key("F9")),
        shortcut(10, "Score text", steps(take(1), {"TitleText": {"input": fixed(TITLE), "field": 1, "text": plant("title text")}}), key("T")),
        shortcut(11, "Start stream", steps({"Stream": {"target": 1, "on": True}}), key("S")),
        shortcut(12, "/srv/%s/clip.mov" % plant("name as path"), steps(take(1)), key("M")),
        shortcut(13, "rtmp://%s.example" % plant("name as address"), steps(take(1)), key("N")),
        shortcut(14, "C:\\%s" % plant("name as drive"), steps(take(1)), key("B")),
    ]


SHARED = ["Take one", "Fade two", "Lower third", "Replay clip", "Next cue", "Run it", "Resting", "Desk go", "Hard cut"]


def theirs(plant):
    """The show that imports: one shortcut is the same, three are in the way, two have nothing to do with it."""
    return [
        shortcut(3, "Take one", steps(take(1)), key("1")),
        shortcut(4, "Lower third", steps({"Overlay": {"channel": 5, "input": fixed(1)}}), key("K")),        # does something else
        shortcut(7, "My fade", steps({"Fade": {"input": fixed(1), "duration_frames": 90}}), key("2", shift=True)),  # has the key of Fade two
        shortcut(8, "My desk", steps(take(2)), key("D"), "desk-go"),                                              # has the OSC name of Desk go
        shortcut(9, "My text", steps({"TitleText": {"input": fixed(TITLE), "field": 1, "text": plant("own title text")}}), key("Q")),
        shortcut(12, "My cut", steps("Cut"), key("C")),
    ]


def rows(report):
    """{name: word} of the lines of a report."""
    out = {}
    for line in report.splitlines():
        word, _, more = line.strip().partition(" ")
        if line.startswith("  ") and word in ("add", "replace", "unbind", "same", "skip", "CONFLICT"):
            name = more.split(": ")[0]
            expect(name not in out, "%s is listed twice: %s" % (name, report))
            out[name] = word
    return out


def compare(listed, before, after, source):
    """What the report listed is what happened to the shortcuts, and nothing else happened."""
    bare = lambda row: {k: v for k, v in row.items() if k != "id"}
    changed = {name for name in set(before) | set(after) if before.get(name) != after.get(name)}
    told = {name for name, word in listed.items() if word in ("add", "replace", "unbind")}
    expect(changed and changed == told, "changed: %s, listed: %s" % (sorted(changed), sorted(told)))
    for name, word in listed.items():
        if word in ("add", "replace"):
            expect(bare(after[name]) == bare(source[name]), "%s is not as in the first show: %s" % (name, after[name]))
            expect((name in before) == (word == "replace"), "%s was listed as %s" % (name, word))
            if word == "replace": expect(after[name]["id"] == before[name]["id"], "%s has another number" % name)
        elif word == "unbind":
            left = dict(before[name], **{part: None for part in ("key", "osc") if after[name][part] is None})
            expect(left == after[name] != before[name], "%s lost more than its key or OSC name: %s" % (name, after[name]))
    numbers = [row["id"] for row in after.values()]
    expect(len(numbers) == len(set(numbers)), "two shortcuts have one number")


def main():
    first, planted = project("first", "fmone", mine)
    second, own = project("second", "fmtwo", theirs)
    before = digests(first), digests(second)
    text = open(first + "/project.json").read()
    for what, secret in planted.items(): expect(found(secret, text), "the %s is not in the first show" % what)
    for form in forms("fmoneexample01"): expect(found("fmoneexample01", "x" + form + "x"), "the search does not see " + form)

    # The export.
    file = WORK + "/desk.fmsettings"
    report = settings(first, "export", file, "--name", "Desk")
    out = open(file).read()
    leaks = [what for what, secret in planted.items() if found(secret, out)]
    expect(not leaks, "the settings file holds: %s" % ", ".join(leaks))
    made = json.loads(out)
    expect(sorted(made) == ["console", "kind", "name", "schema_version", "shortcuts"] and made["console"] == {} and made["kind"] == "settings", "the file has other parts: %s" % sorted(made))
    expect([row["name"] for row in made["shortcuts"]] == SHARED, "the file has %s" % [row["name"] for row in made["shortcuts"]])
    expect("Exported 9 of 14" in report and report.count("  skip ") == 5, "the report of the export: " + report)
    for name in ("skip Score text", "skip Start stream", "skip shortcut 12:", "skip shortcut 13:", "skip shortcut 14:"): expect(name in report, "the report does not say %s: %s" % (name, report))
    expect(digests(first) == before[0], "an export changed the show")
    passed("an export has 9 of 14 shortcuts and none of the %d planted keys, passwords, texts, names and paths, in plain, hex or base64" % len(planted))

    # Where it may go.
    settings(first, "export", file, "--name", "Other", code=1)
    expect(open(file).read() == out, "a second export replaced the file unasked")
    os.symlink(second, WORK + "/elsewhere")
    for at in (second + "/x.fmsettings", second + "/journal/x.fmsettings", WORK + "/elsewhere/x.fmsettings", WORK + "/x.json"): settings(first, "export", at, code=1)
    expect(digests(second) == before[1] and not os.path.exists(WORK + "/x.json"), "a refused export left a file")
    settings(first, "export", file, "--name", "Desk", "--replace")
    expect(open(file).read() == out, "the same export makes another file")
    passed("an export keeps an existing file unless told to replace it, and none goes into a project, also not over a link")

    # Looking changes nothing, and neither does a conflict or a wrong revision.
    plans = {}
    for how, code in (("stop", 1), ("mine", 0), ("file", 0)):
        plans[how] = settings(second, "plan", file, "--merge", how, code=code)
        expect(digests(second) == before[1], "a plan changed the show (%s)" % how)
    expect(rows(plans["stop"]) == {"Take one": "same", "Lower third": "CONFLICT", "Fade two": "CONFLICT", "Desk go": "CONFLICT", "Replay clip": "add", "Next cue": "add",
                                   "Run it": "add", "Resting": "add", "Hard cut": "add"}, "the plan with stop: " + plans["stop"])
    said = settings(second, "import", file, code=1)
    expect("3 conflicts" in said and "nothing was changed" in said and rows(said) == rows(plans["stop"]), "an import with conflicts: " + said)
    for verb in ("plan", "import"):
        for how in ("stop", "mine", "file"):
            said = settings(second, verb, file, "--merge", how, "--expect", "7", code=1)
            expect("expected revision 7, found 1" in said, "a wrong revision: " + said)
    said = settings(first, "export", WORK + "/late.fmsettings", "--expect", "7", code=1)
    expect("expected revision 7, found 1" in said and not os.path.exists(WORK + "/late.fmsettings"), "an export at a wrong revision: " + said)
    expect(digests(second) == before[1], "a refused import changed a byte")
    passed("three plans, an import with three conflicts and six orders with a wrong revision change no byte of the show")

    # Both ways to settle the conflicts, each on a copy of the show.
    source, was = by_name(first), by_name(second)
    for how in ("mine", "file"):
        show = "%s/%s.freemix" % (WORK, how)
        shutil.copytree(second, show, ignore=shutil.ignore_patterns(".writer.lock"))
        kept = rest(show)
        said = settings(show, "import", file, "--merge", how, "--expect", "1")
        listed, now = rows(said), by_name(show)
        expect(listed == rows(plans[how]), "the import lists something else than its plan: %s / %s" % (said, plans[how]))
        compare(listed, was, now, source)
        words = [listed.get(name) for name in ("Lower third", "Fade two", "Desk go", "My fade", "My desk")]
        if how == "mine":
            expect(words == ["skip"] * 3 + [None] * 2 and all(now[name] == was[name] for name in was), "with mine: %s" % listed)
        else:
            expect(words == ["replace", "add", "add", "unbind", "unbind"], "with file: %s" % listed)
            expect(now["My fade"]["key"] is None and now["My desk"]["osc"] is None and now["My desk"]["key"] == was["My desk"]["key"], "the losers: %s %s" % (now["My fade"], now["My desk"]))
        expect(rest(show) == kept and all(found(secret, json.dumps(kept) + json.dumps(now, ensure_ascii=False)) for secret in own.values()), "the import changed something beside the shortcuts")
        inside = everything(show)
        expect(not [what for what, secret in planted.items() if found(secret, inside)], "a secret of the first show came along")
        edits = whole(show)["applied_revision"] - 1
        expect("Saved %d of %d shortcut edits" % (edits, edits) in said and edits >= len([w for w in listed.values() if w in ("add", "replace", "unbind")]), "revision %d: %s" % (edits, said))
        # Once more there is nothing left to do.
        still = digests(show)
        again = settings(show, "import", file, "--merge", how)
        expect("Nothing is pending" in again and digests(show) == still and set(rows(again).values()) <= {"same", "skip"}, "a second import: " + again)
        passed("import with %s: %s; exactly that changed, in %d edits, and a second import changes nothing" % (how, ", ".join("%d %s" % (list(listed.values()).count(w), w) for w in sorted(set(listed.values()))), edits))

    # A file from elsewhere with something in it that a settings file has no place for. With `file` no conflict is in the way.
    hostile = lambda name, action: lambda d: d["shortcuts"].append(dict(d["shortcuts"][0], name=name, key=None, action=action))
    for what, why, change in (("a stream key", "unknown", lambda d: d.update(stream_key="fmhostilesecret")),
                              ("a path of the console", "unknown", lambda d: d["console"].update(recordings="/srv/fmhostilesecret")),
                              ("broken title text", "token", hostile("Text", "actions:title_text.5.1.zz" + b"fmhostilesecret".hex()))):
        bad = copy.deepcopy(made)
        change(bad)
        json.dump(bad, open(WORK + "/bad.fmsettings", "w"))
        said = settings(second, "import", WORK + "/bad.fmsettings", "--merge", "file", code=1)
        print("  %s: %s" % (what, said.strip()))
        expect(why in said and "Settings file:" not in said and not found("fmhostilesecret", said) and digests(second) == before[1], "a file with %s: %s" % (what, said))
    bad = copy.deepcopy(made)
    hostile("Go live", "actions:stream.1.1")(bad)
    json.dump(bad, open(WORK + "/bad.fmsettings", "w"))
    said = settings(second, "plan", WORK + "/bad.fmsettings", "--merge", "file")
    expect(rows(said).get("Go live") == "skip" and "step 1, stream, cannot be saved" in said, "a file with a stream step: " + said)
    settings(second, "import", WORK + "/bad.fmsettings", code=1)
    expect(digests(second) == before[1], "a file with a stream step changed the show")
    passed("a file with a stream key, a path or broken title text is refused whole without repeating it, and a step that starts a stream is never taken")

    said = "\n".join(SAID)
    leaks = [what for what, secret in {**planted, **own}.items() if what not in ("show name", "input name") and found(secret, said)]
    expect(not leaks, "a command printed: %s" % ", ".join(leaks))
    passed("no command printed a planted key, password, text or path (%d runs of freemix-cli)" % len(SAID))


main()
