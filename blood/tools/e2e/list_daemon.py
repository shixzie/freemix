"""The cases of list_daemon.sh. Every picture says which clip and frame it is (schedule_media.py)."""
import json, os, shutil, struct, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from inputs_daemon_kit import runs
from schedule_media import H, W, picture, read_pictures
from schedule_restart import check, note

WORK, BIN, FPS, LIST = os.environ["FM_WORK"], os.environ["FM_BIN"], 30, 50


def movie(clip, frames, path, *more):
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-",
                    "-f", "lavfi", "-i", "sine=%d:r=48000:d=%.6f" % (300 + 60 * clip, frames / FPS), "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-g", "15", "-bf", "0",
                    "-pix_fmt", "yuv420p", "-c:a", "aac", *more, path], input=b"".join(picture(clip, n) for n in range(frames)), check=True)
    return path


def stated(path, seconds):
    """Writes another length into the header of a Matroska file. The pictures stay."""
    data = bytearray(open(path, "rb").read())
    at = data.index(b"\x44\x89\x88", 0, 4096)
    data[at + 3:at + 11] = struct.pack(">d", seconds * 1000)
    open(path, "wb").write(data)
    told = float(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path], capture_output=True, text=True).stdout)
    check("%s states %.1f s" % (os.path.basename(path), seconds), abs(told - seconds) < 0.01, told)
    return path


def build(name, items, **options):
    """`items`: (file, more fields). The list is on Program from the start."""
    bundle = WORK + "/" + name + ".freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    rows = []
    for number, (path, more) in enumerate(items, 1):
        file = "%d-%s" % (number, os.path.basename(path))
        shutil.copy(path, bundle + "/assets/" + file)
        rows.append(dict({"id": number, "asset_uri": "asset://" + file}, **more))
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    row.update(id={"value": LIST}, name="List", kind={"Media": {"asset_uri": rows[0]["asset_uri"]}})
    strip["input"] = {"value": LIST}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["media_lists"] = [{"input": {"value": LIST}, "list": {"items": rows, "options": options, "active": 1, "cycle": 0}}]
    p["main_mix"] = {"desired_program": {"value": LIST}, "desired_preview": {"value": 2}}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Daemon(show.Daemon):
    def __init__(self, bundle, *more):
        show.BUNDLE = bundle
        super().__init__(*more)

    def must(self, *words):
        r = self.cli(*words)
        check(" ".join(words)[:110], r.returncode == 0, (r.stderr or r.stdout).strip()[:300] if r.returncode else "")
        return r.stdout

    def sheet(self):
        return json.loads(self.cli("list", "show", str(LIST), "--json").stdout)

    def until(self, what, good, limit=60):
        end = time.time() + limit
        while time.time() < end:
            sheet = self.sheet()
            if good(sheet):
                return sheet
            time.sleep(0.2)
        check(what, False, {k: sheet[k] for k in ("active", "cycle", "playing", "ended")})
        return sheet

    def end(self):
        self.p.terminate()
        check("the daemon ends", self.p.wait(40) == 0, self.p.returncode)
        return read_pictures(whole_film(self.record))


def after_start(pictures):
    """From the first picture of a clip on."""
    return pictures[next(i for i, p in enumerate(pictures) if p):]


def marks():
    a, b, c = (movie(n, 90, WORK + "/m%d.mp4" % n) for n in (1, 2, 3))
    d = Daemon(build("marks", [(a, {"mark_in": 5, "mark_out": 50}), (b, {}), (c, {"mark_in": 31}), (a, {"mark_out": 40})], auto_next=True))
    d.until("the list ends", lambda s: s["ended"])
    d.must("list", "trim", str(LIST), "2", "10", "33")
    d.must("list", "select", str(LIST), "2")
    time.sleep(0.5)
    d.until("the list ends again", lambda s: s["ended"])
    got = after_start(d.end())
    want = [(1, n) for n in range(5, 50)] + [(2, n) for n in range(90)] + [(3, n) for n in range(31, 90)] + [(1, n) for n in range(40)]
    # The first picture may stand while the daemon starts.
    while got[:2] == [want[0]] * 2:
        got = got[1:]
    first = got[:len(want)]
    wrong = next((i for i, (g, w) in enumerate(zip(first, want)) if g != w), None)
    check("four items with marks: every picture once, in order, nothing between them", first == want, "" if wrong is None else (wrong, got[max(0, wrong - 2):wrong + 4], want[wrong]))
    again = got[len(want):]
    at = next((i for i, p in enumerate(again) if p and p[0] == 2), None)
    want = [(2, n) for n in range(10, 33)] + [(3, n) for n in range(31, 90)] + [(1, n) for n in range(40)]
    check("the same after new marks and a cue", at is not None and again[at:at + len(want)] == want, at if at is None else runs(again[at:at + 70])[:4])


def ways():
    """Each item by its own transition. While two run, the picture is of both and does not read as either."""
    files = [movie(n, 90, WORK + "/w%d.mp4" % n) for n in (1, 2, 3, 4, 5)]
    own = {2: ("Fade", 10), 3: ("Dip", 8), 4: ("Cut", 15)}
    items = [(f, {"transition": {"kind": own[n][0], "duration_frames": own[n][1]}} if n in own else {}) for n, f in enumerate(files, 1)]
    d = Daemon(build("ways", items, auto_next=True, transition={"kind": "Fade", "duration_frames": 20}))
    sheet = d.sheet()
    check("the list tells which item has its own transition", [bool(r.get("transition")) for r in sheet["rows"]] == [False, True, True, True, False])
    d.until("the list ends", lambda s: s["ended"])
    got = after_start(d.end())
    for old, new, frames in ((1, 2, 10), (2, 3, 8), (3, 4, 0), (4, 5, 20)):
        out = [(i, p[1]) for i, p in enumerate(got) if p and p[0] == old]
        into = [(i, p[1]) for i, p in enumerate(got) if p and p[0] == new]
        if not out or not into:
            check("item %d gives way to %d" % (old, new), False)
            continue
        # Both clips run at one picture each: where the old one would show its last frame, and where the new one its first.
        last = out[-1][0] + 89 - out[-1][1]
        first = into[0][0] - into[0][1]
        share = last - first + 1
        # The last picture of the list stands, so count to where it comes first.
        clean = got[first + frames:next(i for i, n in into if n == into[-1][1]) + 1]
        check("item %d comes in over %d pictures, and both run on meanwhile" % (new, frames), 0 <= share - frames <= 1 or share == frames == 0, "%d shared" % share)
        check("item %d runs clean from there" % new, clean[0] == (new, frames) and None not in clean and all(b[1] - a[1] == 1 for a, b in zip(clean, clean[1:])), clean[:2])
        check("item %d runs clean until there" % old, None not in got[max(0, first - 30):first], got[first - 2:first])


def shuffled():
    files = [movie(n, 24, WORK + "/s%d.mp4" % n) for n in range(1, 7)]
    first = build("shuffle", [(f, {}) for f in files], auto_next=True, loop_list=True, shuffle_seed=11)
    twin = WORK + "/twin.freemix"
    shutil.copytree(first, twin)

    def clips(pictures):
        return [p[0] for p, _ in runs([(p[0], 0) for p in after_start(pictures) if p])]
    d = Daemon(first)
    d.until("a third pass", lambda s: s["cycle"] >= 3)
    # Not at a boundary, so that the saved item is the one on Program.
    sheet = d.sheet()
    one = clips(d.end())
    d = Daemon(first)
    back = d.sheet()
    d.until("a sixth pass", lambda s: s["cycle"] >= 6)
    two = clips(d.end())
    d = Daemon(twin)
    d.until("a third pass", lambda s: s["cycle"] >= 3)
    three = clips(d.end())
    note("first run %s, after the restart %s" % (one, two))
    check("the restart goes on in the same pass", back["cycle"] - sheet["cycle"] in (0, 1), (sheet["cycle"], sheet["active"], back["cycle"], back["active"]))
    # The first item of the project leads in the middle of pass 0; whole passes follow it.
    order = {}
    whole = one + (two[1:] if two[0] == one[-1] else two)
    lead = next(k for k in range(6) if len(set(whole[k:k + 6])) == 6 and all(len(set(whole[i:i + 6])) == 6 for i in range(k, len(whole) - 6, 6)) or k == 5)
    passes = [whole[i:i + 6] for i in range(lead, len(whole) - 5, 6)]
    check("every pass has each item once, across the restart too", len(passes) >= 5 and all(sorted(p) == [1, 2, 3, 4, 5, 6] for p in passes), passes)
    check("no item follows itself", all(a != b for a, b in zip(whole, whole[1:])))
    check("the passes differ", len({tuple(p) for p in passes}) >= 4)
    check("the same seed gives the same order", three[:12] == one[:12] and len(three) >= 12, three[:12])


def first_again():
    files = [movie(n, 24, WORK + "/f%d.mp4" % n) for n in range(1, 5)]
    d = Daemon(build("first", [(f, {}) for f in files], auto_next=True, auto_first=True))
    sheet = d.until("the first item is cued", lambda s: not s["playing"])
    check("Auto First cues item 1 and waits", sheet["active"] == 1 and sheet["cycle"] == 0)
    time.sleep(1)
    d.must("list", "options", str(LIST), "shuffle=5")
    sheet = d.sheet()
    check("only the named option changed", sheet["options"]["auto_next"] and sheet["options"]["auto_first"] and sheet["options"]["shuffle_seed"] == 5)
    got = after_start(d.end())
    turns = runs(got)
    check("the first picture of item 1 stands", turns[-1][0] == (1, 0) and turns[-1][1] >= 25, turns[-3:])
    played = [p for p, _ in turns[:-1]]
    check("and nothing black or repeated comes before it", played == [(c, n) for c in range(1, 5) for n in range(24)], [t for t in turns if t[1] > 1 or t[0] is None][:5])


def wrong_lengths():
    """The header says one length and the file holds another. What plays is the file."""
    long = stated(movie(1, 60, WORK + "/long.mkv"), 9.0)
    short = stated(movie(2, 60, WORK + "/short.mkv"), 0.7)
    cut = movie(3, 60, WORK + "/whole.mp4", "-movflags", "+faststart")
    torn = WORK + "/torn.mp4"
    with open(cut, "rb") as f:
        data = f.read()
    with open(torn, "wb") as f:
        f.write(data[:len(data) * 6 // 10])
    last = movie(4, 60, WORK + "/last.mp4")
    # `own`: the item after the short one comes in with a cut of its own, in a list that fades.
    for kind in ("cut", "fade", "own"):
        items = [(long, {}), (short, {}), (torn, {"transition": {"kind": "Cut", "duration_frames": 1}} if kind == "own" else {}), (last, {})]
        d = Daemon(build("wrong-" + kind, items, auto_next=True, transition={"kind": "Cut" if kind == "cut" else "Fade", "duration_frames": 12}))
        d.until("the list of wrong lengths ends", lambda s: s["ended"], 40)
        got = after_start(d.end())
        seen = {c: [p[1] for p in got if p and p[0] == c] for c in (1, 2, 3, 4)}
        stands = [t for t in runs(got)[:-1] if t[0] is not None and t[1] > 1]
        note("%s: first and last picture of each %s; standing: %s" % (kind, {c: (min(v), max(v)) for c, v in seen.items()}, stands))
        check("%s: a file that states 9 s and has 2 plays to its real end, and the list goes on" % kind, max(seen[1]) == 59 and seen[2])
        if kind == "fade":
            check("fade: a file that states 0.7 s and has 2 fades out at the stated end", 7 <= max(seen[2]) <= 12, max(seen[2]))
        else:
            check("%s: a file that states 0.7 s and has 2 plays to its real end" % kind, max(seen[2]) == 59, max(seen[2]))
        check("%s: the item after a torn file plays whole" % kind, max(seen[4]) == 59 and len(set(seen[4])) >= 48)
        holes = [t for t in runs(got) if t[0] is None and t[1] > 14]
        check("%s: no hole on Program, and no picture stands longer than 5" % kind, not holes and all(t[1] <= 5 for t in stands), holes)


try:
    for case in (marks, ways, shuffled, first_again, wrong_lengths):
        if len(sys.argv) < 2 or case.__name__ in sys.argv[1:]:
            note("== " + case.__name__)
            case()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS list_daemon")
sys.exit(bool(show.FAILED))
