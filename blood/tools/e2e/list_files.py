"""The case of list_files.sh."""
import atexit, json, os, shutil, signal, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import Clip
from schedule_restart import BIN, BUNDLE, WORK, check

LIST = 90
NAMES = ["Café Zoë.mp4", "Nacht/Über uns.mp4", "50 off (1).mp4", "a.mp4"]


def build():
    os.makedirs(WORK + "/clips")
    clip = Clip(3, WORK + "/clips")
    subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL)
    for name in NAMES:
        path = BUNDLE + "/assets/show/" + name
        os.makedirs(os.path.dirname(path), exist_ok=True)
        shutil.copy(clip.path, path)
    with open(BUNDLE + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    row = json.loads(json.dumps(next(i for i in p["inputs"] if i["id"]["value"] == 1)))
    strip = json.loads(json.dumps(next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)))
    row.update(id={"value": LIST}, name="List", kind={"Media": {"asset_uri": "asset://show/a.mp4"}})
    strip["input"] = {"value": LIST}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["media_lists"] = [{"input": {"value": LIST}, "list": {"items": [{"id": 1, "asset_uri": "asset://show/a.mp4"}]}}]
    with open(BUNDLE + "/project.json", "w") as f:
        json.dump(whole, f)


def names(text):
    return [x for x in text.splitlines() if x and not x.startswith("#")]


build()
atexit.register(lambda: [x.p.kill() for x in show.DAEMONS if x.p.poll() is None])
d = show.Daemon()
say = lambda r: (r.stderr or r.stdout).strip()[:200]
windows = "#EXTM3U\r\n#EXTINF:2,Café – Zoë\r\nCafé Zoë.mp4\r\nNacht\\Über uns.mp4\r\n50 off (1).mp4\r\n"
files = {"win.m3u": windows.encode("cp1252"), "wide.m3u": "\ufeff".encode("utf-16-le") + windows.encode("utf-16-le"), "mark.m3u8": b"\xef\xbb\xbf" + windows.encode()}
for name, data in files.items():
    with open(WORK + "/" + name, "wb") as f:
        f.write(data)
want = ["show/a.mp4"]
for name in files:
    r = d.cli("list", "import", str(LIST), WORK + "/" + name, "folder=show")
    check("%s goes into the list" % name, r.returncode == 0, say(r) if r.returncode else "")
    want += ["show/" + n for n in NAMES[:3]]
out = d.cli("list", "export", str(LIST))
check("the export prints", out.returncode == 0, say(out) if out.returncode else "")
whole = json.loads(d.cli("list", "export", str(LIST), "--json").stdout)
check("the JSON answer has the same text", whole.get("m3u") == out.stdout and whole.get("input") == LIST)
check("the title is read right too", "Café – Zoë" in out.stdout)
with open(WORK + "/back.m3u8", "w") as f:
    f.write(out.stdout)
r = d.cli("list", "import", str(LIST), WORK + "/back.m3u8")
check("our own export goes back in", r.returncode == 0, say(r) if r.returncode else "")
want += want
project = lambda: json.loads(d.cli("list", "export", str(LIST), "--json").stdout)["m3u"]
again = project()
check("the second half of the list is the first once more", len(names(again)) == len(want) and names(again)[:len(want) // 2] == names(again)[len(want) // 2:], names(again)[:5])
before = names(again)
for name, text in {"drive.m3u": b"C:\\Clips\\a.mp4\r\n", "share.m3u": b"\\\\nas\\clips\\a.mp4\r\n", "web.m3u": b"http://127.0.0.1/a.mp4\n", "up.m3u": b"..\\..\\project.json\n", "sign.m3u": b"50% off.mp4\n"}.items():
    with open(WORK + "/" + name, "wb") as f:
        f.write(b"a.mp4\n" + text)
    r = d.cli("list", "import", str(LIST), WORK + "/" + name, "folder=show")
    check("%s, which names what the project cannot have, is refused whole" % name, r.returncode != 0 and names(project()) == before, say(r))
# Types that other programs write. Each is chosen, opened by the reader and measured.
sound = ["-f", "lavfi", "-i", "sine=f=440:r=48000:d=6"]
types = {"Windows.wmv": ["-f", "lavfi", "-i", "testsrc2=s=320x180:r=25:d=6", *sound, "-c:v", "wmv2", "-c:a", "wmav2"], "Mac.aiff": [*sound, "-c:a", "pcm_s24be"]}
for name, words in types.items():
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", *words, BUNDLE + "/assets/show/" + name], check=True)
with open(WORK + "/types.m3u", "w") as f:
    f.write("".join(name + "\n" for name in types))
r = d.cli("list", "import", str(LIST), WORK + "/types.m3u", "folder=show")
if check("a WMV and an AIFF go into the list", r.returncode == 0, say(r) if r.returncode else ""):
    first = len(want) + 1
    want += ["show/" + name for name in types]
    sheet = lambda: json.loads(d.cli("list", "show", str(LIST), "--json").stdout)
    for at, name in enumerate(types):
        until, seen = time.time() + 20, {}
        r = d.cli("list", "select", str(LIST), str(sheet()["rows"][first - 1 + at]["item"]))
        check("%s is chosen" % name, r.returncode == 0, say(r) if r.returncode else "")
        while time.time() < until:
            seen = sheet()
            row = seen["rows"][first - 1 + at]
            if row.get("played_ms") and seen["ready"] and seen["active"] == row["item"]:
                break
            time.sleep(0.2)
        check("%s is measured and has a reader" % name, seen["ready"] and seen["active"] == row["item"] and abs((row.get("played_ms") or 0) - 6000) <= 150, (row, seen["ready"], seen["active"]))
d.p.send_signal(signal.SIGTERM)
d.p.wait(30)
with open(BUNDLE + "/project.json") as f:
    p = json.load(f)["project"]
saved = [i["asset_uri"] for i in next(m for m in p["media_lists"] if m["input"]["value"] == LIST)["list"]["items"]]
check("the saved show names the files", saved == ["asset://" + n for n in want], [x for x in zip(saved, want) if x[0] != "asset://" + x[1]][:3])
if show.FAILED:
    show.finish()
print("PASS list_files")
