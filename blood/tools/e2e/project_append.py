"""Exercise the offline Studio launcher against actual bundles and file locks."""
import fcntl
import json
import os
from pathlib import Path
import subprocess
import wave


BIN = Path(os.environ["FM_BIN"]).resolve()
WORK = Path(os.environ["FM_WORK"]).resolve()
TARGET = WORK / "On air.freemix"
SOURCE = WORK / "Guest show.freemix"
PRIVATE = "private-browser-address.invalid"


def run(*args, code=0):
    proc = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True,
                          env=dict(os.environ, HOME=str(WORK)), timeout=30)
    assert PRIVATE not in proc.stdout + proc.stderr, "private address was printed"
    assert proc.returncode == code, (args, proc.returncode, proc.stdout, proc.stderr)
    return proc.stdout


def project(*args, code=0):
    return run(BIN / "freemix-rejoin-probe", "project", *args, code=code)


def status(path):
    return json.loads(run(BIN / "freemix-cli", "status", path, "--json"))


def tree(root):
    return {path.relative_to(root): path.read_bytes() for path in root.rglob("*") if path.is_file()}


def prepare():
    project("new", TARGET, "--name", "On air")
    project("new", SOURCE, "--name", "Guest show")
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
    project("check", SOURCE)
    # Make Program unlike the source and ensure recovery keeps this edit.
    run(BIN / "freemix-cli", "cut", TARGET)
    return asset


def refusals(asset):
    before = tree(TARGET)
    project("append", TARGET, TARGET, code=1)
    project("append", TARGET, SOURCE, "--max-mib", "1", code=1)
    for folder in (TARGET, SOURCE):
        with (folder / ".writer.lock").open("rb+") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            project("append", TARGET, SOURCE, code=1)
    outside = asset.rename(WORK / "other.wav")
    project("append", TARGET, SOURCE, code=1)
    asset.symlink_to(outside)
    project("append", TARGET, SOURCE, code=1)
    asset.unlink()
    outside.rename(asset)
    assert before == tree(TARGET), "a refusal changed the target"
    print("  same bundle, size limit, both locks, missing media and links refused cleanly")


def append(asset):
    before = status(TARGET)
    source = tree(SOURCE)
    count = asset.stat().st_size
    recent = WORK / "recent.json"
    answer = project("append", TARGET, SOURCE, "--recent", recent)
    assert "appended\tinputs=4\tscenes=1\trenamed=5\treused=0" in answer, answer
    assert f"copied\tfiles=1\tbytes={count}" in answer and "1 network or browser" in answer, answer
    assert str(TARGET) in project("recent", "--recent", recent)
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
    project("save-as", TARGET, copy)
    show = json.loads((copy / "project.json").read_text())["project"]
    rows = show["inputs"][4:]
    scene = show["scenes"][-1]
    assert rows[3]["kind"]["Scene"]["scene_id"] == scene["id"] != show["scenes"][0]["id"]
    assert scene["layers"][0]["source"]["Input"]["id"] == rows[1]["id"]
    uri = rows[0]["kind"]["Media"]["asset_uri"]
    assert uri == rows[1]["kind"]["Media"]["asset_uri"] and uri.startswith("asset://imports/")
    assert (copy / "assets" / uri.removeprefix("asset://")).read_bytes() == asset.read_bytes()
    assert rows[2]["kind"]["Browser"]["browser"].get("url", "about:blank") == "about:blank"
    again = project("append", TARGET, SOURCE)
    assert "reused=1" in again and "copied\tfiles=0\tbytes=0" in again, again
    assert tree(SOURCE) == source, "the source was changed"
    SOURCE.rename(WORK / "Away.freemix")
    assert "media\t" not in project("check", TARGET)
    final = status(TARGET)
    assert final["revision"] == after["revision"] + 1 and len(final["inputs"]) == 12
    print("  references survive save-as, a second append reuses the file, source can go offline")


if __name__ == "__main__":
    path = prepare()
    refusals(path)
    append(path)
