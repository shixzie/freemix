"""The cases of cycle_daemon.sh. Inputs: 50 a numbered movie, 60 Program itself, 70 a full picture for the overlay, 80 the replay."""
import copy, socket, json, os, shutil, subprocess, sys, time, urllib.error, urllib.parse, urllib.request
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import inputs_daemon_kit as kit
import schedule_restart as show
from schedule_media import H, W, picture, read_pictures
from schedule_restart import check, note, ports

WORK, BIN, FPS = os.environ["FM_WORK"], os.environ["FM_BIN"], 30
MOVIE, FEED, CARD, REPLAY, COPY, WALL = 50, 60, 70, 80, 81, 82
MOVIE_MARK, CARD_MARK, FRAMES = 9, 30, 1800
PLACE = {"x": 0, "y": 0, "width": W, "height": H, "quarterTurns": 0, "tiltMillidegrees": 0, "anchorX": 5000, "anchorY": 5000}


def encode(frames, *out):
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-", *out], input=b"".join(frames), check=True)


def build():
    bundle = WORK + "/cycle.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    encode((picture(MOVIE_MARK, n) for n in range(FRAMES)), "-c:v", "libx264", "-preset", "veryfast", "-crf", "8", "-g", "12", "-pix_fmt", "yuv420p", bundle + "/assets/movie.mp4")
    encode([picture(CARD_MARK, 0)], "-vf", "scale=in_range=tv:out_range=pc,format=rgb24", "-frames:v", "1", bundle + "/assets/card.png")
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    row, strip = copy.deepcopy(p["inputs"][0]), copy.deepcopy(p["input_audio_strips"][0])
    row.update(id={"value": MOVIE}, name="Movie", kind={"Media": {"asset_uri": "asset://movie.mp4"}})
    strip["input"] = {"value": MOVIE}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    first = p["outputs"][0]["id"]["value"]
    if len(p["outputs"]) < 2:
        p["outputs"].append(dict(copy.deepcopy(p["outputs"][0]), id={"value": first + 1}, name="Clean"))
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle, p["outputs"][1]["id"]["value"]


class Daemon(show.Daemon):
    def __init__(self, bundle, *more):
        show.BUNDLE = bundle
        self.vmix = ports(1)[0]
        super().__init__("--vmix-listen", "127.0.0.1:%d" % self.vmix, "--vmix-tcp-role", "operator+graphics", *more)
        self.serial = 0
        self.project = self.agent("show.get")["project"]

    def must(self, *words):
        r = self.cli(*words)
        check(" ".join(words)[:110], r.returncode == 0, (r.stderr or r.stdout).strip()[:300] if r.returncode else "")
        return r.stdout

    def ask(self, method, **args):
        """(answered, answer or the words of the refusal)."""
        grants = [w for g in ("graphics-read", "edit", "record", "switch", "replay") for w in ("--grant", g)]
        where = ["--project", self.project] if getattr(self, "project", None) else []
        r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, "-", "--control", "127.0.0.1:%d" % self.control, *where, *(grants if where else [])],
                           input=json.dumps(args), capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=show.ADMIN), timeout=30)
        return r.returncode == 0, (r.stdout if r.returncode == 0 else r.stderr + r.stdout).strip()

    def agent(self, method, **args):
        good, said = self.ask(method, **args)
        if not check(method, good, "" if good else said[-400:]):
            show.finish()
        return json.loads(said)

    def write(self, method, **args):
        self.serial += 1
        now = self.agent("show.get")
        return self.ask(method, **dict(args, project=now["project"], log=now["log"], revision=now["revision"], retryKey="cycle.%d" % self.serial))

    def do(self, method, **args):
        good, said = self.write(method, **args)
        check("%s %s" % (method, json.dumps(args)[:80]), good, "" if good else said[-400:])

    def function(self, name, **parameters):
        """Over vMix TCP: only there can a role that edits layers be granted."""
        line = "FUNCTION %s %s\r\n" % (name, urllib.parse.urlencode(parameters))
        with socket.create_connection(("127.0.0.1", self.vmix), timeout=10) as c, c.makefile("rb") as answers:
            c.sendall(line.encode())
            for said in answers:
                if said.startswith(b"FUNCTION "):
                    return said.startswith(b"FUNCTION OK"), said.decode().strip()
        return False, "no answer"



def refused(d, name, act, words):
    """The door says no, in words that name the loop, and the show stays as it was."""
    before = d.agent("show.get")["revision"]
    good, said = act()
    check(name + " is refused in words", not good and any(w in said for w in words), said.replace("\n", " ")[-260:])
    after = d.agent("show.get")["revision"]
    check(name + " changes nothing", before == after, "" if before == after else "%s, then %s" % (before, after))


def doors(d):
    itself = ["draw itself"]
    d.do("scenes.create", name="Wall")
    d.do("scenes.create", name="Inner")
    wall, inner = [s["scene"] for s in d.agent("scenes.list")["scenes"]][-2:]
    layer = lambda scene, number, source: dict(scene=scene, layer=str(number), index=0, name="L%d" % number, enabled=True, zOrder=0, geometry=PLACE, input=str(source))
    d.must("input", "add", str(WALL), "Wall", "scene:" + wall)
    d.must("input", "add", str(WALL + 1), "Wall copy", "virtual:%d" % WALL)
    d.must("input", "add", str(WALL + 2), "Inner", "scene:" + inner)
    d.do("scenes.addLayer", **layer(wall, 1, MOVIE))
    d.do("scenes.addLayer", **layer(inner, 1, WALL))
    refused(d, "agent: a scene with its own input", lambda: d.write("scenes.addLayer", **layer(wall, 2, WALL)), itself)
    refused(d, "agent: a scene with a copy of its own input", lambda: d.write("scenes.addLayer", **layer(wall, 2, WALL + 1)), itself)
    refused(d, "agent: a scene with a scene that shows it", lambda: d.write("scenes.setSource", scene=wall, layer="1", input=str(WALL + 2)), itself)

    def vmix(name, **parameters):
        return d.function(name, **parameters)
    for name in ("SetLayer", "SetMultiViewOverlay"):
        refused(d, "vMix %s with the input itself" % name, lambda: vmix(name, Input="Wall", Value="1,Wall"), itself)
        refused(d, "vMix %s with a scene that shows it" % name, lambda: vmix(name, Input="Wall", Value="1,Inner"), itself)
    good, said = vmix("SetLayer", Input="Wall", Value="1,Movie")
    check("vMix SetLayer with another input is taken", good, said[:200])

    remote = lambda *words: (lambda r: (r.returncode == 0, r.stderr + r.stdout))(d.cli(*words))
    loop = ["show itself"]
    d.must("mix", "set", "2", "Two", "output_only", "input:%d" % MOVIE)
    d.must("mix", "set", "3", "Three", "output_only", "mix:2")
    refused(d, "console: a mix that shows itself", lambda: remote("mix", "set", "2", "Two", "output_only", "mix:2"), loop)
    refused(d, "console: a mix that shows a mix that shows it", lambda: remote("mix", "set", "2", "Two", "output_only", "mix:3"), loop)
    refused(d, "agent: a mix that shows a mix that shows it", lambda: d.write("mixes.configure", mix=2, name="Two", program="mix:3"), loop)
    d.must("mix", "clear", "3")
    d.must("mix", "clear", "2")

    d.must("input", "add", str(REPLAY), "Replay", "replay")
    d.must("input", "add", str(COPY), "Replay copy", "virtual:%d" % REPLAY)


def replay_doors(d):
    """What the replay records must not be the replay."""
    inner = [s["scene"] for s in d.agent("scenes.list")["scenes"]][-1]
    layer = lambda scene, number, source: dict(scene=scene, layer=str(number), index=0, name="L%d" % number, enabled=True, zOrder=0, geometry=PLACE, input=str(source))
    camera = lambda *inputs: dict(sources=[str(i) for i in inputs], retentionSeconds=30, transition="cut")
    feedback = ["shows the replay", "cannot record itself", "cannot show the replay"]
    refused(d, "agent: the replay as its own camera", lambda: d.write("replay.configure", **camera(REPLAY)), feedback)
    refused(d, "agent: a copy of the replay as its camera", lambda: d.write("replay.configure", **camera(COPY)), feedback)
    d.do("scenes.addLayer", **layer(inner, 2, COPY))
    refused(d, "agent: a scene with the replay as its camera", lambda: d.write("replay.configure", **camera(WALL + 2)), feedback)
    d.do("scenes.removeLayer", scene=inner, layer="2")
    d.do("replay.configure", **camera(MOVIE))


def feed(d):
    """Program in a scene on Program: every level is one picture behind, and it ends when the scene leaves the air."""
    d.must("input", "add", str(FEED), "Feed", "program-feed")
    d.do("scenes.create", name="Mirror")
    mirror = d.agent("scenes.list")["scenes"][-1]["scene"]
    small = dict(PLACE, x=W // 2, y=H // 2, width=W // 2, height=H // 2)
    d.do("scenes.addLayer", scene=mirror, layer="1", index=0, name="Movie", enabled=True, zOrder=0, geometry=PLACE, input=str(MOVIE))
    d.do("scenes.addLayer", scene=mirror, layer="2", index=1, name="Program", enabled=True, zOrder=1, geometry=small, input=str(FEED))
    d.must("input", "add", str(FEED + 1), "Mirror", "scene:" + mirror)
    d.do("switcher.preview", input=str(FEED + 1))
    d.do("switcher.cut")
    time.sleep(2)
    # The movie is on Preview since the cut.
    d.do("switcher.cut")
    time.sleep(1)


def loads(bundle):
    """The same loops written into the project file."""
    with open(bundle + "/project.json") as f:
        good = json.load(f)

    def attempt(name, change, words):
        bad = copy.deepcopy(good)
        change(bad["project"])
        path = WORK + "/bad.freemix"
        shutil.rmtree(path, ignore_errors=True)
        shutil.copytree(bundle, path)
        # Only the file speaks: no journal goes on top of it.
        for left in os.listdir(path):
            if left not in ("project.json", "assets"):
                (shutil.rmtree if os.path.isdir(path + "/" + left) else os.remove)(path + "/" + left)
        with open(path + "/project.json", "w") as f:
            json.dump(bad, f)
        try:
            r = subprocess.run([BIN + "/freemixd", "serve", path, "--sim", "--port", str(ports(1)[0])], capture_output=True, text=True, timeout=20, env=dict(os.environ, HOME=WORK + "/home"))
            code, said = r.returncode, r.stderr + r.stdout
        except subprocess.TimeoutExpired:
            code, said = 0, "it runs"
        check("project file: %s is refused in words" % name, code != 0 and any(w in said for w in words), "%s %s" % (code, said.strip().replace("\n", " ")[-260:]))

    def scene_loop(p):
        scene = next(s for s in p["scenes"] if s["name"] == "Wall")
        scene["layers"][0]["source"] = {"Input": {"id": {"value": WALL}}}

    def copies(p):
        rows = {r["id"]["value"]: r for r in p["inputs"]}
        rows[WALL + 1]["kind"]["Alias"]["target"] = {"value": COPY}
        rows[COPY]["kind"]["Alias"]["target"] = {"value": WALL + 1}

    def camera(p):
        p["replay"]["sources"] = [{"value": COPY}]
    attempt("a scene that shows itself", scene_loop, ["would show itself"])
    attempt("two copies of each other", copies, ["would show itself"])
    attempt("a copy of the replay as its camera", camera, ["replay.sources lists input %d, which shows the replay. A camera of the replay may not show the replay" % COPY])


def main():
    bundle, out = build()
    clean = WORK + "/clean.mp4"
    os.makedirs(WORK + "/exports")
    # Only direct sources may be granted, so a scene is never a camera here: that rule is judged by the engine's tests.
    d = Daemon(bundle, "--allow-replay", str(MOVIE), "--replay-dir", WORK + "/replay", "--replay-export-dir", WORK + "/exports", "--record-program-2", clean, "--record-output-2", str(out))
    d.must("input", "add", str(CARD), "Card", "image:asset://card.png")
    doors(d)
    d.must("route", "set", "2", str(out), "program", "--overlays", "clean")
    replay_doors(d)
    d.do("switcher.preview", input=str(MOVIE))
    d.do("switcher.cut")
    time.sleep(1)
    for _ in range(3):
        d.do("overlays.take", channel=1, input=str(CARD))
        time.sleep(1)
        d.do("overlays.clear", channel=1)
        time.sleep(1)
    feed(d)
    d.p.terminate()
    check("the daemon ends", d.p.wait(40) == 0, d.p.returncode)
    dirty_rows, clean_rows = kit.runs(p and p[0] for p in read_pictures(whole_film(d.record))), kit.runs(p and p[0] for p in read_pictures(whole_film(clean)))
    note("Program: " + " ".join("%sx%d" % tuple(r) for r in dirty_rows)[:400])
    note("clean:   " + " ".join("%sx%d" % tuple(r) for r in clean_rows)[:400])
    shown = [n for mark, n in dirty_rows if mark == CARD_MARK]
    check("Program had the overlay three times", len(shown) == 3 and min(shown) >= 20, shown)
    check("the clean route never had it", clean_rows and all(mark != CARD_MARK for mark, _ in clean_rows))
    got = read_pictures(clean)
    first = next((i for i, p in enumerate(got) if p and p[0] == MOVIE_MARK), len(got))
    part = got[first:]
    check("from the cut on, every clean picture is the movie's, whole, in step", len(part) > 200 and kit.smooth(part), "%d pictures" % len(part))
    # The pictures, not only their marks. The overlay covers everything; the upper half is compared, where the later scene with
    # Program in its lower right quarter has only the movie.
    half = W * (H // 2)
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", clean, "-map", "0:v:0", "-pix_fmt", "gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], capture_output=True, check=True).stdout
    far = []
    for i in range(first, len(got), 7):
        want, have = picture(MOVIE_MARK, got[i][1])[:half] if got[i] else b"", raw[i * W * H:i * W * H + half]
        far.append(sum(abs(a - b) for a, b in zip(want, have)) / half if want else 255)
    card = sum(abs(a - b) for a, b in zip(picture(MOVIE_MARK, 0)[:half], picture(CARD_MARK, 0))) / half
    check("and differs from the movie by the encoder's loss only", far and max(far) < 4, "at most %.2f of 255 on average; the overlay would be %.1f" % (max(far or [255]), card))
    loads(bundle)


try:
    main()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS cycle_daemon")
sys.exit(bool(show.FAILED))
