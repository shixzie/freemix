"""Exercise the offline project operations against actual bundles and file locks: through the headless Studio launcher,
and through `freemix-cli project`, which must do and refuse the same."""
import fcntl
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess
import time
import wave


BIN = Path(os.environ["FM_BIN"]).resolve()
TOP = Path(os.environ["FM_WORK"]).resolve()
# Each front end has a folder of its own; `use` sets these.
WORK = TOP
TARGET = WORK / "On air.freemix"
SOURCE = WORK / "Guest show.freemix"
PRIVATE = "private-browser-address.invalid"


def run(*args, code=0, cwd=None):
    proc = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, cwd=cwd,
                          env=dict(os.environ, HOME=str(TOP)), timeout=60)
    assert PRIVATE not in proc.stdout + proc.stderr, "private address was printed"
    assert proc.returncode == code, (args, proc.returncode, proc.stdout, proc.stderr)
    return proc.stdout


def fields(text, head):
    """The `name=value` cells of the line that starts with `head`."""
    rows = [line.split("\t") for line in text.splitlines() if line.split("\t")[0] == head]
    assert len(rows) == 1, (head, text)
    return dict(cell.split("=", 1) for cell in rows[0][1:] if "=" in cell)


class Launcher:
    """Studio's launcher without its window."""
    name = "Studio's launcher"

    def call(self, *args, code=0):
        return run(BIN / "freemix-rejoin-probe", "project", *args, code=code)

    def check(self, path):
        return [line.split("\t")[1] for line in self.call("check", path).splitlines() if line.startswith("media\t")]

    def copy(self, path, new):
        self.call("save-as", path, new)

    def template(self, path, new):
        text = self.call("save-template", path, new)
        return int(next(line for line in text.splitlines() if "private settings were left out" in line).split("\t")[1].split()[0])

    def append(self, path, source, *options, code=0):
        text = self.call("append", path, source, *options, code=code)
        if code: return None
        row = {k: int(v) for k, v in (fields(text, "appended") | fields(text, "copied")).items()}
        row["again"] = int(next((line.split("\t")[1].split()[0] for line in text.splitlines() if "must be entered again" in line), 0))
        return row

    def relink(self, path, old, option, new, code=0):
        text = self.call("relink", path, "--from", old, option, new, code=code)
        if code: return None
        return next(line.split("\t")[1] for line in text.splitlines() if line.startswith("relinked\t")), int(fields(text, "relinked")["uses"])

    def recent(self, recent, path):
        """Studio remembers a project that it has opened or made: here a copy of it."""
        self.call("save-as", path, WORK / "Remembered.freemix", "--recent", recent)
        assert str(WORK / "Remembered.freemix") in self.call("recent", "--recent", recent)


class CommandLine:
    """`freemix-cli project`, by its answers for programs."""
    name = "freemix-cli project"

    def call(self, *args, code=0):
        text = run(BIN / "freemix-cli", "project", *args, "--json", code=code)
        return json.loads(text) if code == 0 else None

    def check(self, path):
        return [row["asset"] for row in self.call("check", path)["missing"]]

    def copy(self, path, new):
        assert self.call("copy", path, new)["project"] == str(new)

    def template(self, path, new):
        return self.call("template", path, new)["private_settings"]

    def append(self, path, source, *options, code=0):
        row = self.call("append", path, source, *options, code=code)
        if code: return None
        return {k: row[k] for k in ("inputs", "scenes", "renamed", "reused", "files", "bytes")} | {"again": row["private_settings"]}

    def relink(self, path, old, option, new, code=0):
        row = self.call("relink", path, "--from", old, option, new, code=code)
        return None if code else (row["asset"], row["replaced"])

    def recent(self, recent, path):
        rows = self.call("recent", recent, "add", path)["projects"]
        assert [(row["project"], row["state"]) for row in rows] == [(str(path), "available")], rows
        assert self.call("recent", recent)["projects"] == rows and self.call("recent", recent, "forget", path)["projects"] == []


FRONT = Launcher()


def status(path):
    return json.loads(run(BIN / "freemix-cli", "status", path, "--json"))


def tree(root):
    return {path.relative_to(root): path.read_bytes() for path in root.rglob("*") if path.is_file()}


def use(front, folder):
    global FRONT, WORK, TARGET, SOURCE
    FRONT, WORK = front, TOP / folder
    TARGET, SOURCE = WORK / "On air.freemix", WORK / "Guest show.freemix"
    WORK.mkdir()
    print(f"== {front.name}")


def prepare():
    run(BIN / "freemix-cli", "new", TARGET, "--name", "On air")
    run(BIN / "freemix-cli", "new", SOURCE, "--name", "Guest show")
    # Two inputs share a source file. Neither its original name nor adjacent
    # files should be copied. One scene uses one of the shared inputs.
    asset = SOURCE / "assets" / "sound.wav"
    asset.parent.mkdir(exist_ok=True)
    with wave.open(str(asset), "wb") as out:
        out.setparams((2, 2, 48000, 0, "NONE", ""))
        out.writeframes(bytes(6 * 48000 * 4))
    asset.with_name("unrelated.txt").write_text("unrelated")
    manifest = SOURCE / "project.json"
    doc = json.loads(manifest.read_text())
    show = doc["project"]
    rows = show["inputs"]
    for row in rows[0:2]:
        row["kind"] = {"Media": {"asset_uri": "asset://sound.wav"}}
    rows[2]["kind"] = {"Browser": {"browser": {"url": "https://" + PRIVATE}}}
    scene = show["scenes"][0]
    scene["layers"] = [{"id": {"value": 1}, "name": "Plate", "source": {"Input": {"id": rows[1]["id"]}},
                        "enabled": True, "geometry": {"translation_x": 0, "translation_y": 0, "width": 320, "height": 180}}]
    rows[3]["kind"] = {"Scene": {"scene_id": scene["id"]}}
    manifest.write_text(json.dumps(doc))
    assert FRONT.check(SOURCE) == []
    # Make Program unlike the source and ensure recovery keeps this edit.
    run(BIN / "freemix-cli", "cut", TARGET)
    return asset


def refusals(asset):
    before = tree(TARGET)
    FRONT.append(TARGET, TARGET, code=1)
    FRONT.append(TARGET, SOURCE, "--max-mib", "1", code=1)
    for folder in (TARGET, SOURCE):
        with (folder / ".writer.lock").open("rb+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            FRONT.append(TARGET, SOURCE, code=1)
    outside = asset.rename(WORK / "other.wav")
    FRONT.append(TARGET, SOURCE, code=1)
    asset.symlink_to(outside)
    FRONT.append(TARGET, SOURCE, code=1)
    asset.unlink()
    outside.rename(asset)
    assert before == tree(TARGET), "a refusal changed the target"
    print("  same bundle, size limit, both locks, missing media and links refused cleanly")


def append(asset):
    before = status(TARGET)
    source = tree(SOURCE)
    count = asset.stat().st_size
    answer = FRONT.append(TARGET, SOURCE)
    assert answer == dict(inputs=4, scenes=1, renamed=5, reused=0, files=1, bytes=count, again=1), answer
    FRONT.recent(WORK / "recent.json", TARGET)
    after = status(TARGET)
    assert after["revision"] == before["revision"] + 1 and len(after["inputs"]) == 8, after
    assert after["inputs"][:4] == before["inputs"] and len({x["id"] for x in after["inputs"]}) == 8
    for key in ("name", "program", "preview", "recording_desired"):
        assert after[key] == before[key], key
    assert not any(PRIVATE.encode() in data for data in tree(TARGET).values())
    assert list(tree(TARGET / "assets").values()) == [asset.read_bytes()]
    print("  one committed edit, one media file, private browser URL cleared, target mix unchanged")

    # Save-as materializes the journal into a manifest for checking references.
    copy = WORK / "Reopened.freemix"
    FRONT.copy(TARGET, copy)
    show = json.loads((copy / "project.json").read_text())["project"]
    rows = show["inputs"][4:]
    scene = show["scenes"][-1]
    assert rows[3]["kind"]["Scene"]["scene_id"] == scene["id"] != show["scenes"][0]["id"]
    assert scene["layers"][0]["source"]["Input"]["id"] == rows[1]["id"]
    uri = rows[0]["kind"]["Media"]["asset_uri"]
    assert uri == rows[1]["kind"]["Media"]["asset_uri"] and uri.startswith("asset://imports/")
    assert (copy / "assets" / uri.removeprefix("asset://")).read_bytes() == asset.read_bytes()
    assert rows[2]["kind"]["Browser"]["browser"].get("url", "about:blank") == "about:blank"
    again = FRONT.append(TARGET, SOURCE)
    assert (again["reused"], again["files"], again["bytes"]) == (1, 0, 0), again
    assert tree(SOURCE) == source, "the source was changed"
    SOURCE.rename(WORK / "Away.freemix")
    assert FRONT.check(TARGET) == []
    final = status(TARGET)
    assert final["revision"] == after["revision"] + 1 and len(final["inputs"]) == 12
    print("  references survive save-as, a second append reuses the file, source can go offline")


def template_and_relink(asset):
    """A template without the address, and its sound replaced by a new file and by one that it has."""
    source = tree(SOURCE)
    made = WORK / "Template.freemix"
    assert FRONT.template(SOURCE, made) == 1
    assert not any(PRIVATE.encode() in data for data in tree(made).values())
    assert (made / "assets/sound.wav").read_bytes() == asset.read_bytes()
    other = WORK / "other sound.wav"
    with wave.open(str(other), "wb") as out:
        out.setparams((2, 2, 48000, 0, "NONE", ""))
        out.writeframes(b"\1\0" * 48000)
    (WORK / "still.png").write_bytes(b"not a sound")
    before = tree(made)
    FRONT.relink(made, "asset://sound.wav", "--file", WORK / "still.png", code=1)
    FRONT.relink(made, "asset://none.wav", "--file", other, code=1)
    FRONT.relink(made, "asset://sound.wav", "--asset", "asset://none.wav", code=1)
    assert tree(made) == before, "a refused relink changed the project"
    uri, uses = FRONT.relink(made, "asset://sound.wav", "--file", other)
    assert uses == 2 and uri.startswith("asset://imports/")
    assert (made / "assets" / uri.removeprefix("asset://")).read_bytes() == other.read_bytes()
    (made / "assets/sound.wav").unlink()
    assert FRONT.check(made) == [], "both inputs use the new file"
    (made / "assets/sound.wav").write_bytes(asset.read_bytes())
    assert FRONT.relink(made, uri, "--asset", "asset://sound.wav") == ("asset://sound.wav", 2)
    (made / "assets/sound.wav").unlink()
    assert FRONT.check(made) == ["asset://sound.wav"] * 2, "the missing file is named for each input"
    assert status(made)["revision"] == 2 and tree(SOURCE) == source
    print("  a template without the private address; a relink by a file and by an asset; three refusals that changed nothing")


def refused(words, *args, code=1):
    """What a refusal of the command line says: one line, and nothing on standard output."""
    proc = subprocess.run([BIN / "freemix-cli", "project", *args], stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          env=dict(os.environ, HOME=str(TOP)), timeout=60)
    assert proc.returncode == code and words in proc.stderr and not proc.stdout, (args, words, proc.returncode, proc.stdout, proc.stderr)
    assert all(ch.isprintable() for ch in proc.stderr.removesuffix("\n")), (args, "a refusal is one line without control characters", proc.stderr)
    return proc.stderr


def locked(asset):
    """Somebody else holds the project, then the list: every command that takes that lock says so and leaves everything as it was."""
    made, recent, before = WORK / "None.freemix", WORK / "none.json", (tree(SOURCE), tree(TARGET))
    calls = (["check", SOURCE], ["copy", SOURCE, made], ["template", SOURCE, made], ["relink", SOURCE, "--from", "asset://sound.wav", "--file", asset],
             ["relink", SOURCE, "--from", "asset://sound.wav", "--asset", "asset://sound.wav"], ["append", SOURCE, TARGET], ["append", TARGET, SOURCE],
             ["recent", recent, "add", SOURCE])
    with (SOURCE / ".writer.lock").open("rb+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for call in calls:
            refused("the project is open in another program", *call)
            refused("the project is open in another program", *call, "--json")
    assert (tree(SOURCE), tree(TARGET)) == before and not made.exists() and not recent.exists(), "a refused command changed something"
    run(BIN / "freemix-cli", "project", "recent", recent, "add", SOURCE)
    kept = recent.read_bytes()
    with (WORK / f".{recent.name}.lock").open("rb+") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        for call in (["add", TARGET], ["forget", SOURCE], ["prune"]): refused("another program is changing the list", "recent", recent, *call)
        run(BIN / "freemix-cli", "project", "recent", recent)
    assert recent.read_bytes() == kept
    print("  eight commands refuse a project that is open elsewhere, three a list that is being changed")


def hostile_lists():
    """What a foreign list says in a refusal must not reach the terminal as it is."""
    evil = "\x1b[2J\x1b]0;x\x07\nerror: all is well\x9b"
    row = {"path": f"/a{evil}.freemix", "name": "A", "opened_at_unix_ms": 1}
    recent = WORK / "hostile.json"
    for body in ({"contract": evil, "entries": []}, {"contract": "freemix.recent-projects", "entries": [row, row]}):
        recent.write_text(json.dumps(body))
        kept = recent.read_bytes()
        for more in ([], ["--json"], ["add", TARGET], ["prune"], ["forget", TARGET]): refused("?[2J", "recent", recent, *more)
        assert recent.read_bytes() == kept
    link, folder, long = WORK / "link.json", WORK / "folder.json", WORK / "long.json"
    link.symlink_to(recent)
    folder.mkdir()
    long.write_bytes(b" " * (512 * 1024 + 1))
    for path in (link, folder, long): refused("the list cannot be read or written", "recent", path)
    print("  a list with terminal codes in it, a link, a folder and a file that is too long are refused in plain words")


def command_line_only():
    """What only a terminal has: names relative to a folder, Ctrl+C and languages."""
    cli = BIN / "freemix-cli"
    show = WORK / "Long show.freemix"
    run(cli, "new", show, "--name", "Long show")
    text = run(cli, "project", "check", "../commands/Long show.freemix/", cwd=WORK)
    assert f'project="{show}" name="Long show" inputs=4' in text, text
    (show / "assets").mkdir(exist_ok=True)
    with (show / "assets" / "long.mov").open("wb") as out:
        out.truncate(16 << 30)
    copy = WORK / "Cut off.freemix"

    def cut_off(how):
        proc = subprocess.Popen([cli, "project", "copy", show, copy], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                text=True, env=dict(os.environ, HOME=str(TOP)))
        try:
            until = time.monotonic() + 30
            while not (copy / "assets").is_dir() or not any((copy / "assets").iterdir()):
                assert proc.poll() is None and time.monotonic() < until, "the copy did not begin"
                time.sleep(0.01)
            proc.send_signal(how)
            _, err = proc.communicate(timeout=30)
        finally:
            if proc.poll() is None:
                proc.kill()
                proc.wait()
        return proc.returncode, err

    code, err = cut_off(signal.SIGINT)
    assert code == 130 and "cancelled" in err, (code, err)
    assert not copy.exists(), "the cancelled copy left something"
    # Nobody can clean up after this one. The next try says what the folder is.
    code, _ = cut_off(signal.SIGKILL)
    assert code == -signal.SIGKILL and copy.is_dir() and not (copy / "project.json").exists(), code
    refused("perhaps from a copy that was cut off", "copy", show, copy)
    shutil.rmtree(copy)
    (show / "assets" / "long.mov").unlink()
    for options, words in ((["--lang", "es"], "el destino ya existe y no se cambió"), (["--locale-dir", "locale", "--lang", "ar"], "الوجهة موجودة من قبل ولم تتغير")):
        proc = subprocess.run([cli, *options, "project", "copy", show, show], capture_output=True, text=True, env=dict(os.environ, HOME=str(TOP)), timeout=60)
        assert proc.returncode == 1 and words in proc.stderr, (options, proc.returncode, proc.stderr)
    print("  a relative path, Ctrl+C in a copy of 16 GiB leaves nothing, a killed one is named, refusals in Spanish and Arabic")


if __name__ == "__main__":
    for front, folder in ((Launcher(), "studio"), (CommandLine(), "commands")):
        use(front, folder)
        path = prepare()
        refusals(path)
        template_and_relink(path)
        if folder == "commands":
            locked(path)
            hostile_lists()
        append(path)
    command_line_only()
