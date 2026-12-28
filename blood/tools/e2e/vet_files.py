"""See vet_files.sh."""
import json, os, shutil, struct, subprocess, sys, time

CLI, PROBE, WORK, MARK = os.environ["FM_BIN"] + "/freemix-cli", os.environ["FM_BIN"] + "/freemix-rejoin-probe", os.environ["FM_WORK"], "vet-files-word"
# The notes of a run belong to it alone, whatever the caller has set.
os.environ["XDG_STATE_HOME"] = WORK + "/.local/state"
CRASHED, SLOW = "this file made the checker fail; it was not loaded", "this file took the checker too long; it was not loaded"
# On a full machine the deadline comes before the child has used up its processor time. Then the file is not to blame.
STARVED = "the checker did not get enough processor time, so the file was not loaded; try again"


def told(says, text):
    """Whether a refusal says it, in the words of the command line or with the capital letter of Studio."""
    return any(one in text or one[0].upper() + one[1:] in text for one in ((says, STARVED) if says == SLOW else (says,)))


faults = []


def check(good, what):
    if not good:
        faults.append(what)
        print("   ! " + what)
    return good


def run(args, marked=False, stdin=None, slow=60):
    env = dict(os.environ, HOME=WORK)
    env.pop("FREEMIX_LOCALE_DIR", None)
    if marked: env["FREEMIX_VET_SELFTEST"] = MARK
    p = subprocess.run(args, input=stdin, stdin=subprocess.DEVNULL if stdin is None else None, capture_output=True, env=env, timeout=slow)
    return p.returncode, p.stdout.decode("utf-8", "replace"), p.stderr.decode("utf-8", "replace")


def tree(folder):
    """Every file of a project with its bytes; the lock file has none."""
    return {os.path.join(at, n): open(os.path.join(at, n), "rb").read() for at, _, names in os.walk(folder) for n in names}


def write(name, data):
    path = WORK + "/" + name
    with open(path, "wb") as f: f.write(data)
    return path


def pack(folder):
    out = b""
    names = ["project.json"] + ["journal/" + n for n in sorted(os.listdir(folder + "/journal"))] if os.path.isdir(folder + "/journal") else ["project.json"]
    for name in names:
        data = open(folder + "/" + name, "rb").read()
        out += struct.pack("<Q", len(name)) + name.encode() + struct.pack("<Q", len(data)) + data
    return out


def report(program, word, data):
    code, _, said = run([program, "try-input", word], stdin=data)
    rows = [l.split("\t") for l in said.split("\n") if l.startswith("FREEMIX_TRIED\t")]
    if code != 0 or len(rows) != 1: return None
    r = dict(c.split("=", 1) for c in rows[0][1:])
    return int(r["bytes"]), r["unit"], int(r["walked"]), r["verdict"]


def svg(n): return ('<svg xmlns="http://www.w3.org/2000/svg" width="1920" height="1080">%s</svg>' % "".join('<rect x="%d" y="9" width="7" height="7" fill="#abcdef"/>' % (i * 20) for i in range(n))).encode()


def psd(): return b"8BPS" + struct.pack(">HxxxxxxHIIHH", 1, 3, 32, 48, 8, 3) + struct.pack(">III", 0, 0, 0) + b"\0\0" + b"\x40" * (3 * 32 * 48)


def xaml(n): return ('<Canvas xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" Width="400" Height="200">%s</Canvas>' % "".join('<Rectangle Canvas.Left="%d" Width="9" Height="9" Fill="#FF102030"/>' % (i * 10) for i in range(n))).encode()


def vmix(n):
    one = "<Shortcut><DisplayType>Default</DisplayType><ID>8c95891c-f0b1-45c1-b5d2-d6353d72%04x</ID><ExpandedKey>%s</ExpandedKey><Key>None</Key><Function>Cut</Function></Shortcut>"
    return ('<?xml version="1.0" encoding="utf-8"?><ShortcutsTemplate><Name>Desk</Name><Shortcuts>%s</Shortcuts></ShortcutsTemplate>' % "".join(one % (i, "ABCDEFGHIJKLMNOPQRSTUVWXYZ"[i]) for i in range(n))).encode()


def cdl(n): return ("<ColorCorrectionCollection>%s</ColorCorrectionCollection>" % "".join('<ColorCorrection id="c%d"><SOPNode><Slope>1 1.1 0.9</Slope><Offset>0 0 0.01</Offset><Power>1 1 1</Power></SOPNode><SatNode><Saturation>0.9</Saturation></SatNode></ColorCorrection>' % i for i in range(n))).encode()


def show(name="show"):
    path = WORK + "/" + name + ".freemix"
    code, out, err = run([CLI, "new", path])
    assert code == 0, err
    return path


def make_samples():
    base = show("samples")
    keys = WORK + "/keys-sample.json"
    for key in ("F1", "F2", "F3"):
        code, _, err = run([CLI, "keymap", keys, "set", key, "cut"])
        assert code == 0, err
    for args in (["starter", "take", "apply"], ["export", WORK + "/desk.fmsettings"]):
        code, out, err = run([CLI, "settings", base] + args)
        assert code == 0, out + err
    recent = WORK + "/recent-sample.json"
    code, out, err = run([CLI, "project", "recent", recent, "add", base])
    assert code == 0, out + err
    read = lambda p: open(p, "rb").read()
    inputs = len(json.load(open(base + "/project.json")).get("project", json.load(open(base + "/project.json")))["inputs"])
    words = read("locale/ar.po")
    return {
        "project": (pack(base), inputs), "svg": (svg(40), 40), "psd": (psd(), 1), "archived": (xaml(30), 30),
        "inputs": (("name,source\n" + "".join("Truck %d,admission:%d\n" % (i, i + 1) for i in range(40))).encode(), 40),
        "playlist": (("#EXTM3U\n" + "/m/clip.mp4\n" * 200).encode(), len("#EXTM3U\n" + "/m/clip.mp4\n" * 200)), "keys": (read(keys), 3), "shortcuts": (vmix(20), 20),
        "settings": (read(WORK + "/desk.fmsettings"), 1), "catalogue": (words, words.count(b"\nmsgctxt ")), "cdl": (cdl(50), 50),
        "surface": (json.dumps(SURFACE).encode(), 1), "recent": (read(recent), 1),
    }


# A file of each kind, how much is in it, and which program reads it.
SURFACE = {"version": 1, "devices": [{"id": "desk", "midi": "Desk"}], "faders": [{"device": "desk", "control": "bend.1", "target": "strip.1"}]}
CLI_WORDS = ("project", "svg", "psd", "archived", "inputs", "playlist", "keys", "shortcuts", "settings", "catalogue", "recent")
STUDIO_WORDS = ("project", "svg", "cdl", "surface", "keys", "settings", "catalogue")


def whole(samples):
    print("== the checker read the whole file")
    for program, words in ((CLI, CLI_WORDS), (PROBE, STUDIO_WORDS)):
        for word in words:
            data, wanted = samples[word]
            got, half = report(program, word, data), report(program, word, data[:len(data) // 2])
            # How many records or console settings there are, the file does not say outright.
            good = got is not None and got[0] == len(data) and got[3] == "taken" and (got[2] >= wanted if word in ("project", "settings", "surface") else got[2] == wanted)
            check(good, "%s %s: %d wanted, said %s" % (os.path.basename(program), word, wanted, got))
            check(half is not None and half[0] == len(data) // 2 and (half[3] == "refused" or got is None or half[2] < got[2]), "%s: half of it: %s" % (word, half))
            print("   %-22s %-10s %7d bytes: %s %s; half of it: %s %s" % (os.path.basename(program), word, len(data), got and got[2], got and got[1], half and half[3], half and half[2]))


def marked(word, data, end):
    """The same file with the word in it that makes the checker's child fail. Without the variable it is an ordinary file."""
    tag = (MARK + "-" + end).encode()
    if word in ("svg", "cdl"): return data + b"<!-- " + tag + b" -->"
    if word == "archived" or word == "shortcuts": return data + b"<!-- " + tag + b" -->"
    if word == "inputs": return data + b"%s,admission:500\n" % tag
    if word == "playlist": return data + b"/m/" + tag + b".mp4\n"
    if word == "catalogue": return data + b"\n# " + tag + b"\n"
    return data + b"\n" + tag


def project_calls(path, other):
    """Every `project` command that reads the project at `path`; `other` is a good one. None may make a file."""
    c, new, uri = [CLI, "project"], WORK + "/must-not-be.freemix", "asset://clip.mov"
    return [c + ["check", path], c + ["copy", path, new], c + ["template", path, new], c + ["relink", path, "--from", uri, "--file", WORK + "/clip.mov"],
        c + ["relink", path, "--from", uri, "--asset", uri], c + ["append", path, other], c + ["append", other, path], c + ["recent", WORK + "/must-not-be.json", "add", path]]


def cli_calls(word, path, target):
    c = [CLI]
    return {
        "project": [c + ["status", path], c + ["cut", path], c + ["stream-services", path], c + ["render", path, WORK + "/p.ppm"], c + ["settings", path, "export", WORK + "/x.fmsettings"]] + project_calls(path, target),
        "svg": [c + ["svg-import", target, path]], "psd": [c + ["psd-import", target, path]], "archived": [c + ["archived-import", target, path], c + ["archived-report", path]],
        "inputs": [c + ["remote", "127.0.0.1:9", "input", "batch", path]], "playlist": [c + ["remote", "127.0.0.1:9", "list", "import", "1", path]],
        "keys": [c + ["keymap", path, "list"]], "shortcuts": [c + ["keymap", WORK + "/own-keys.json", "import-vmix", path]], "settings": [c + ["settings", target, "import", path]],
        "recent": [c + ["project", "recent", path], c + ["project", "recent", path, "add", target], c + ["project", "recent", path, "prune"], c + ["project", "recent", path, "forget", target]],
    }[word]


def crashes(samples):
    print("== a reader that fails is a refusal, and nothing has changed")
    target = show("target")
    for word in CLI_WORDS:
        for end, says in (("trap", CRASHED), ("slow", SLOW)):
            if word == "catalogue":
                folder = WORK + "/words-" + end
                os.makedirs(folder, exist_ok=True)
                write("words-%s/ar.po" % end, marked(word, samples[word][0], end))
                path, calls = folder, [[CLI, "--locale-dir", folder, "status", target]]
            elif word == "project":
                path = show("foreign-" + end)
                body = json.load(open(path + "/project.json"))
                body.get("project", body)["name"] = MARK + "-" + end
                json.dump(body, open(path + "/project.json", "w"))
                calls = cli_calls(word, path, target)
            else:
                path = write("foreign-%s.%s" % (end, {"archived": "xaml", "settings": "fmsettings", "inputs": "csv", "playlist": "m3u", "keys": "json", "shortcuts": "xml", "recent": "json"}.get(word, word)), marked(word, samples[word][0], end))
                calls = cli_calls(word, path, target)
            for call in calls if end == "trap" else calls[:1]:
                before = (tree(target), tree(path) if os.path.isdir(path) else open(path, "rb").read())
                started = time.monotonic()
                code, out, err = run(call, marked=True)
                took = time.monotonic() - started
                kept = before == (tree(target), tree(path) if os.path.isdir(path) else open(path, "rb").read())
                # A language that cannot be used is left out, with a warning; the command itself goes on.
                wanted = (0,) if word == "catalogue" else (1, 2)
                check(code in wanted and told(says, err), "%s %s, %s: status %d, %r" % (word, end, call[1:3], code, (out + err)[-300:]))
                check(kept, "%s %s, %s: something changed" % (word, end, call[1:3]))
                if call is calls[0]: print("   cli    %-10s %s: status %d after %.2f s: %s" % (word, end, code, took, err.strip().split("\n")[-1 if word != "catalogue" else 0][:110]))
            plain = run(calls[0])
            check(not told(says, plain[2]) and plain[0] >= 0, "%s: without the variable it is an ordinary file: %s" % (word, plain[2][-200:]))
    for word in STUDIO_WORDS:
        for end, says in (("trap", CRASHED), ("slow", SLOW)):
            path = {"project": WORK + "/foreign-%s.freemix" % end, "catalogue": WORK + "/words-" + end}.get(word) or write("studio-%s.%s" % (end, word), marked(word, samples[word][0], end))
            before = tree(path) if os.path.isdir(path) else open(path, "rb").read()
            code, out, err = run([PROBE, "opens", word, path], marked=True)
            text = out + err
            check(code == 0 and "opened" not in out and told(says, text), "studio %s %s: status %d, %r" % (word, end, code, text[-300:]))
            check(before == (tree(path) if os.path.isdir(path) else open(path, "rb").read()), "studio %s %s: something changed" % (word, end))
            print("   studio %-10s %s: %s" % (word, end, (err if word == "catalogue" else out).strip().split("\n")[0][:110]))
        if word in ("project", "catalogue", "keys", "settings", "surface"): continue
        good = write("studio-good." + word, samples[word][0])
        code, out, err = run([PROBE, "opens", word, good])
        check(out.strip() == "opened", "studio opens a good %s: %s" % (word, out + err))
    code, out, err = run([PROBE, "opens", "project", target])
    check(out.strip() == "opened", "studio opens a good project: %s" % (out + err))


def hidden():
    """Nothing in or around a project keeps one of its files from the child."""
    print("== the child gets every file that the program will read")
    # What lies beside the journal cannot keep the journal from the child, which would then find nothing wrong.
    def many(folder):
        for i in range(300): open(folder + "/a%d" % i, "w").close()

    def closed(folder):
        open(folder + "/a", "w").close()
        os.chmod(folder + "/a", 0)

    def long(folder):
        with open(folder + "/a", "wb") as f: f.truncate(161 << 20)

    good = show("hidden-good")
    write("clip.mov", b"a clip")
    for name, beside in (("300 files", many), ("a file that cannot be read", closed), ("a file of 161 MiB", long), ("a folder that cannot be listed", lambda folder: os.chmod(folder, 0o300))):
        path = show("beside-" + beside.__name__.strip("<>"))
        check(run([CLI, "cut", path])[0] == 0, "a project with a journal")
        with open(path + "/journal/journal.log", "ab") as f: f.write(MARK.encode() + b"-trap")
        beside(path + "/journal")
        code, _, err = run([CLI, "status", path], marked=True)
        check(code == 1 and CRASHED in err, "%s: the child gets the journal all the same: %d %s" % (name, code, err[-200:]))
        # The same for each command that reads a project, on either side.
        before = tree(good)
        for call in project_calls(path, good):
            code, out, err = run(call, marked=True)
            check(code == 1 and CRASHED in err and not out, "%s: %s: the child gets the journal all the same: %d %s" % (name, " ".join(call[1:3]), code, (out + err)[-200:]))
        check(before == tree(good), "%s: the good project is as it was" % name)
        if beside is many:
            code, out, err = run([PROBE, "project", "append", show("gets-inputs"), path], marked=True)
            check(code == 1 and CRASHED in out + err, "%s: nor are its inputs appended to another project: %d %s" % (name, code, (out + err)[-200:]))
        os.chmod(path + "/journal", 0o700)
    # The other way round: the reader comes to the closed journal only after it has read the manifest.
    path = show("closed-journal")
    check(run([CLI, "cut", path])[0] == 0, "a project with a journal")
    body = json.load(open(path + "/project.json"))
    body.get("project", body)["name"] = MARK + "-trap"
    json.dump(body, open(path + "/project.json", "w"))
    os.chmod(path + "/journal/journal.log", 0)
    code, _, err = run([CLI, "status", path], marked=True)
    check(code == 1 and CRASHED in err, "a journal that cannot be read: the child gets the manifest all the same: %d %s" % (code, err[-200:]))
    # A pipe that nobody writes to: whoever opens it like a file waits for ever.
    for name in ("journal.log", "journal_progress", "journal_timers", "script_runs", "script_log.1.jsonl", "script_log.jsonl"):
        pipe = show("pipe-" + name)
        os.makedirs(pipe + "/journal", exist_ok=True)
        if os.path.exists(pipe + "/journal/" + name): os.remove(pipe + "/journal/" + name)
        os.mkfifo(pipe + "/journal/" + name)
        began = time.time()
        run([CLI, "status", pipe], slow=20)
        check(time.time() - began < 15, "a pipe in place of %s: the command ends" % name)
    # A journal that comes after a good verdict: that was one on a project without it. The journal is another project's,
    # because one that has had edits does not open without its own.
    gives, gets = show("gives-journal"), show("gets-journal")
    check(run([CLI, "cut", gives])[0] == 0, "a project with a journal")
    with open(gives + "/journal/journal.log", "ab") as f: f.write(MARK.encode() + b"-trap")
    check(not os.path.exists(gets + "/journal"), "a new project has no journal")
    time.sleep(2.5)
    for word in (False, True):
        code, _, err = run([CLI, "status", gets], marked=word)
        check(code == 0, "without a journal it opens: %d %s" % (code, err[-200:]))
    os.rename(gives + "/journal", gets + "/journal")
    code, _, err = run([CLI, "status", gets], marked=True)
    check(code == 1 and CRASHED in err, "with the journal there a child reads it: %d %s" % (code, err[-200:]))
    linked()


def linked():
    """What `project` finds behind a link it refuses, and what it only copies it does not look into."""
    good = show("linked-good")
    for name in ("journal", "journal/journal.log"):
        path = show("linked-" + name.replace("/", "-"))
        check(run([CLI, "cut", path])[0] == 0, "a project with a journal")
        with open(path + "/journal/journal.log", "ab") as f: f.write(MARK.encode() + b"-trap")
        away = WORK + "/" + name.replace("/", "-") + "-away"
        os.rename(path + "/" + name, away)
        os.symlink(away, path + "/" + name)
        before = tree(good)
        for call in project_calls(path, good):
            code, out, err = run(call, marked=True)
            check(code == 1 and not out, "a link in place of %s: %s: %d %s" % (name, " ".join(call[1:3]), code, (out + err)[-200:]))
        check(before == tree(good), "a link in place of %s: the good project is as it was" % name)
    # The name of a module in large letters: no child gets it, because no command loads it.
    path, digest = show("large-letters"), "AB" * 32
    os.makedirs(path + "/assets/AB")
    trap = MARK.encode() + b"-trap"
    with open(path + "/assets/AB/" + digest, "wb") as f: f.write(trap)
    code, out, err = run([CLI, "project", "check", path], marked=True)
    check(code == 0, "a module under large letters stops nobody who does not load it: %d %s" % (code, err[-200:]))
    code, out, err = run([CLI, "project", "copy", path, WORK + "/large-copy.freemix"], marked=True)
    check(code == 0 and open(WORK + "/large-copy.freemix/assets/AB/" + digest, "rb").read() == trap, "and is copied byte for byte: %d %s" % (code, err[-200:]))
    for left in ("must-not-be.freemix", "must-not-be.json"):
        check(not os.path.lexists(WORK + "/" + left), "a refused command made %s" % left)


def notes():
    """What a child has read well is not tried again. With the trap on, a project that opens was answered from the note: a child would have failed."""
    print("== a verdict is remembered, and only a good one")
    path, kept = show("noted"), WORK + "/.local/state/freemix/checked"
    file = path + "/project.json"
    body = json.load(open(file))
    body.get("project", body)["name"] = MARK + "-trap"
    json.dump(body, open(file, "w"))
    call = [CLI, "status", path]
    opens = lambda **more: run(call, **more)[0] == 0
    names = lambda: set(os.listdir(kept)) if os.path.isdir(kept) else set()
    before = names()
    check(not opens(marked=True) and not opens(marked=True) and names() == before, "a refusal leaves no note, and is made again")
    if not check(opens() and len(names() - before) == 1, "a good reading leaves one note, though the file has only just changed"): return
    check(opens(marked=True), "the note answers for the bytes at once, though the file has only just changed: no child was started")
    time.sleep(2.5)
    check(opens(marked=True) and opens(marked=True), "and it still does when the file has settled")
    note = kept + "/" + (names() - before).pop()
    check(os.stat(kept).st_mode & 0o777 == 0o700 and os.stat(note).st_mode & 0o777 == 0o600, "folder and note are private")

    def again(what):
        check(not opens(marked=True), what + ": a child read it again")
        time.sleep(2.5)
        check(opens() and opens(marked=True), what + ": afterwards it is remembered again")

    # Same length, and the old time put back: only the system's own time of change tells.
    st, data = os.stat(file), open(file, "rb").read()
    with open(file, "r+b") as f: f.write(data.replace(b"Input 1", b"Input 9", 1))
    os.utime(file, ns=(st.st_atime_ns, st.st_mtime_ns))
    check(os.stat(file).st_size == st.st_size and os.stat(file).st_mtime_ns == st.st_mtime_ns, "the file looks as old and as long as before")
    again("a file changed under its old time and length")
    os.makedirs(path + "/journal", exist_ok=True)
    # One that no program reads changes nothing.
    open(path + "/journal/.other", "w").close()
    check(opens(marked=True), "a file in the journal that nobody reads does not count")
    extra = path + "/journal/script_runs"
    open(extra, "w").close()
    again("a new file in the journal")
    os.remove(extra)
    check(not opens(marked=True), "a file gone from the journal: a child read it again")
    time.sleep(2.5)
    check(opens() and opens(marked=True), "remembered once more")
    link = path + "/journal/script_log.jsonl"
    os.symlink(file, link)
    time.sleep(2.5)
    check(opens() and not opens(marked=True), "with a link among the files nothing is remembered")
    os.remove(link)
    check(opens(marked=True) or (opens() and opens(marked=True)), "without it the note counts again")
    # Another build of the program: same readers here, but nobody can know that.
    other = WORK + "/other-cli"
    shutil.copy(CLI, other)
    check(run([other, "status", path], marked=True)[0] != 0, "another build does not take this one's note")
    check(run([CLI, "status", path], marked=True)[0] == 0, "and this one's note is still there")
    # The note of now: each fault below must be the only reason to refuse it.
    good = open(note, "rb").read()
    check(opens(marked=True), "the note counts before it is damaged")
    for what, bad in (("cut short", good[:-9]), ("empty", b""), ("of another version", good.replace(b".3\n", b".2\n", 1))):
        with open(note, "wb") as f: f.write(bad)
        check(not opens(marked=True), "a note that is %s does not count" % what)
    with open(note, "wb") as f: f.write(good)
    check(opens(marked=True), "the whole note counts")
    os.chmod(note, 0o644)
    check(not opens(marked=True), "a note that others can read does not count")
    os.chmod(note, 0o600)
    os.rename(kept, kept + "-real")
    os.symlink(path, kept)
    check(not opens(marked=True) and opens(), "without a usable folder every call tries the file, and still works")
    os.remove(kept)
    os.rename(kept + "-real", kept)
    # Our own changes: the command itself reads back what it wrote, so the next one needs no child.
    cut = [CLI, "cut", path]
    check(run(cut)[0] == 0 and run(cut, marked=True)[0] == 0 and run(cut, marked=True)[0] == 0, "a command after a command starts no child")
    log = path + "/journal/journal.log"
    with open(log, "ab") as f: f.write(b"{")
    check(run(cut, marked=True)[0] != 0, "one byte from elsewhere in between, and a child read it again")


def bench():
    """What the check adds: the child's whole life, which includes a reading of its own."""
    print("== a project with 256 inputs, the most a show takes")
    print("   " + next((l.split(":")[1].strip() for l in open("/proc/cpuinfo") if l.startswith("model name")), "?"))
    path = show("large")
    rows = json.load(open(path + "/project.json"))
    project = rows.get("project", rows)
    first, strip = project["inputs"][0], project["input_audio_strips"][0]
    for i in range(len(project["inputs"]), 256):
        row = json.loads(json.dumps(first))
        row["id"] = i + 1 if not isinstance(first["id"], dict) else {"value": i + 1}
        row["name"] = "Input %d" % (i + 1)
        project["inputs"].append(row)
        project["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": i + 1}))
    json.dump(rows, open(path + "/project.json", "w"))
    size = os.path.getsize(path + "/project.json")
    data = pack(path)
    small = show("small")

    def times(call, n=100, stdin=None, touch=None, first=None):
        """`first` is a command that runs before each measured one, at once and unmeasured."""
        run(call, stdin=stdin)
        out = []
        for _ in range(n):
            if touch: os.utime(touch)
            if first: assert run(first)[0] == 0
            t = time.perf_counter()
            code, _, err = run(call, stdin=stdin)
            out.append((time.perf_counter() - t) * 1000)
            assert code == 0, err[-300:]
        out.sort()
        return out[n // 2], out[-1]

    # A file that has only just changed is not remembered.
    time.sleep(2.5)
    for name, folder in (("4 inputs", small), ("256 inputs", path)):
        rows = [("status, nothing changed", times([CLI, "status", folder])), ("status, just changed", times([CLI, "status", folder], touch=folder + "/project.json"))]
        # Each cut changes the manifest and the journal, so the next command finds files that nobody has checked but us.
        cut, status = [CLI, "cut", folder], [CLI, "status", folder]
        rows += [("cut right after a cut", times(cut, first=cut)), ("status right after a cut", times(status, first=cut))]
        # The program of before has no checker.
        if run([CLI, "try-input", "project"], stdin=pack(folder))[0] == 0: rows.append(("of that, the checker's child", times([CLI, "try-input", "project"], stdin=pack(folder))))
        for what, (mid, worst) in rows: print("   %-11s %-30s median %6.2f ms, worst %6.2f ms" % (name, what, mid, worst))
    print("   project.json of 256 inputs: %d bytes; %s" % (size, report(CLI, "project", data)))


try:
    if sys.argv[1:2] == ["bench"]: bench()
    else:
        found = make_samples()
        whole(found)
        crashes(found)
        hidden()
        notes()
except Exception as e:
    import traceback
    traceback.print_exc()
    faults.append(repr(e))
print("faults=%d" % len(faults))
sys.exit(1 if faults else 0)
