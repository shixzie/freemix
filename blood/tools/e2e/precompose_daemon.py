"""The run behind precompose_daemon.sh. Input 30 shows scene 2, which is marked, and input 31 shows scene 3, which is not.
Both draw the same inputs and the same nested scene 4, so one edit changes both on one frame."""
import json, os, secrets, struct, subprocess, sys, time, zlib
from data_daemon import BIN, Daemon
from program_film import whole_film

ROOT = os.environ["FM_WORK"] + "/precompose"
MIB = 1 << 20


class Plan:
    """What `Daemon` wants to know."""
    RUN, SECRETS = ROOT, {}
    keys = {k: secrets.token_hex(24) for k in ("operator", "viewer", "admin")}
    daemons, said = [], []

    def fail(self, why):
        for d in self.daemons:
            if d.child.poll() is None: d.child.kill()
        sys.exit("  " + why)


P = Plan()


def need(ok, why):
    if not ok: P.fail(why)


def run(*words):
    r = subprocess.run(words, stdin=subprocess.DEVNULL, capture_output=True)
    need(r.returncode == 0, "%s: %s" % (words[0], r.stderr.decode()[-500:]))
    return r.stdout


def png(path, w, h, seed, alpha):
    """Slopes and squares, with see-through parts if `alpha`."""
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = []
    for y in range(h):
        row = bytearray(b"\0")
        for x in range(w):
            on = (x // 40 + y // 40 + seed) % 2
            row += bytes(((x * 255 // w + seed * 40) % 256, y * 255 // h, 200 if on else 40, (255 if on else x * 255 // w) if alpha else 255))
        rows.append(bytes(row))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 6, 0, 0, 0)) + part(b"IDAT", zlib.compress(b"".join(rows), 1)) + part(b"IEND", b""))


def layer(n, source, at, **more):
    x, y, w, h = at
    return dict({"id": {"value": n}, "name": "Layer %d" % n, "source": source, "enabled": True, "geometry": {"translation_x": x, "translation_y": y, "width": w, "height": h}, "z_order": n}, **more)


def place(x, y, w, h): return {"x": x, "y": y, "width": w, "height": h, "quarterTurns": 0, "tiltMillidegrees": 0, "anchorX": 5000, "anchorY": 5000}


def shown(n): return {"Input": {"id": {"value": n}}}


def new_show(name, w, h, rate, moving, marked):
    bundle = "%s/%s.freemix" % (ROOT, name)
    run(BIN + "/freemix-cli", "new", bundle)
    os.makedirs(bundle + "/assets/slides", exist_ok=True)
    png(bundle + "/assets/back.png", w, h, 0, False)
    png(bundle + "/assets/mark.png", w // 2, h // 2, 1, True)
    for n in range(3): png(bundle + "/assets/slides/%d.png" % n, w // 4, h // 4, 2 + n, False)
    run("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d:d=3" % (w // 2, h // 2, rate), "-pix_fmt", "yuv420p", bundle + "/assets/clip.mp4")
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, fps = whole["project"], {"num": rate, "den": 1}
    p["settings"]["frame_rate"] = fps
    p["settings"]["video"].update(dims={"width": w, "height": h}, rate=fps)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    kinds = {10: {"Image": {"config": {"asset_uri": "asset://back.png"}}}, 11: {"Image": {"config": {"asset_uri": "asset://mark.png"}}}}
    if moving:
        kinds[12] = {"Slideshow": {"config": {"source": {"Folder": {"folder": "asset://slides"}}, "slide_frames": 2 * rate, "transition_frames": 10, "transition": "Fade", "fit": "Fit",
                                              "random_order": False, "loop_list": True, "seed": None}}}
        kinds[13] = {"Media": {"asset_uri": "asset://clip.mp4", "playback": {"end_action": "Hold"}}}
    kinds[30], kinds[31] = ({"Scene": {"scene_id": {"value": n}, "audio_source": None}} for n in (2, 3))
    for n, kind in kinds.items():
        p["inputs"].append(dict(json.loads(json.dumps(row)), id={"value": n}, name="Input %d" % n, kind=kind))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": n}))
    luma = {"Luma": {"0": {"low": 60, "high": 200, "softness": 40, "invert": False}}}
    layers = [layer(1, shown(10), (0, 0, w, h)), layer(2, {"Scene": {"id": {"value": 4}}}, (0, 0, w, h)),
              layer(3, shown(11), (w // 8, h // 8, w // 2, h // 2), opacity=210), layer(4, shown(10), (w // 2, h // 3, w // 3, h // 3), key=luma),
              layer(5, shown(11), (w // 3, h // 2, w // 3, h // 3), effects=[{"name": "saturation", "parameters": [40]}, {"name": "blur", "parameters": [4]}])]
    tracks = []
    if moving:
        layers += [layer(6, shown(12), (w * 5 // 8, h // 16, w // 4, h // 4)), layer(7, shown(13), (w // 16, h * 5 // 8, w // 3, h // 3))]
        # Moves from 9 s to 11 s of the show.
        tracks = [{"layer": {"value": 3}, "property": "x", "keyframes": [{"frame": 270, "value": w // 8}, {"frame": 330, "value": w // 3}]}]
    p["scenes"] = [r for r in p["scenes"] if r["id"]["value"] not in (2, 3, 4)]
    p["scenes"] += [{"id": {"value": n}, "name": "Scene %d" % n, "layers": layers, "animation": {"tracks": tracks}} for n in (2, 3)]
    p["scenes"].append({"id": {"value": 4}, "name": "Nested", "background": {"red": 0, "green": 0, "blue": 0, "alpha": 0}, "layers": [layer(1, shown(11), (w // 2, 0, w // 3, h // 3))]})
    p["scene_flatten"] = [{"scene": {"value": 2}, "mode": "Precompose"}] if marked else []
    p["main_mix"] = {"desired_program": {"value": 30}, "desired_preview": {"value": 10}}
    p["automix"].update(enabled=False)
    if moving: p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": {"Input": {"input": {"value": 31}}}, "overlays": "Clean", "audio": "Master"})
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)
    return bundle


def reuse(d): return json.loads(d.http("GET", "/api/media/status")[1]).get("scene_reuse")


def metrics(d): return {r["metric"]: r.get("value") for r in d.agent("stats.get", {})["rows"]}


def pictures(path):
    """The checksum of every recorded picture, by its time."""
    out = {}
    for line in run("ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "framemd5", "-").decode().splitlines():
        if line.startswith("#"): continue
        cells = [c.strip() for c in line.split(",")]
        out[int(cells[2])] = cells[5]
    return out


def same():
    W, H, RATE = 640, 360, 30
    a, b = ROOT + "/marked.mkv", ROOT + "/plain.mkv"
    d = Daemon(P, new_show("same", W, H, RATE, True, True), "--record-program", a, "--record-program-2", b, "--record-output-2", "2", "--record-on-start")
    seen = []

    def still(what):
        """Something changed, and the picture was kept again after it."""
        end = time.monotonic() + 15
        first = reuse(d) or {"drawn": 0, "reused": 0}
        while True:
            now = reuse(d) or {"drawn": 0, "reused": 0, "kept": 0}
            if now["kept"] and now["reused"] > first["reused"]: break
            need(time.monotonic() < end, "after %s the scene was not kept again: %r" % (what, now))
            time.sleep(0.05)
        seen.append(what)
        return now

    def edit(what, method, **values):
        drawn = reuse(d)["drawn"]
        d.agent(method, values, "edit")
        end = time.monotonic() + 5
        while reuse(d)["drawn"] == drawn: need(time.monotonic() < end, "%s was accepted and the kept picture stayed" % what); time.sleep(0.05)
        still(what)

    held = still("the start")
    need(0 < held["bytes"] <= held["limit_bytes"] == 128 * MIB, "the pictures held are %r" % held)
    edit("a place in the nested scene", "scenes.setGeometry", scene="4", layer="1", geometry=place(W // 4, H // 5, W // 2, H // 2))
    edit("effects in the nested scene", "scenes.setEffects", scene="4", layer="1", effects=[{"name": "brightness_contrast", "parameters": [20, 30]}])
    d.agent("designs.create", {"title": "40", "name": "Third", "preset": "lower_third", "width": W, "height": H}, "edit")
    edit("a title in the nested scene", "scenes.addLayer", scene="4", layer="2", index=1, name="Title", input="40", enabled=True, zOrder=5, geometry=place(0, 0, W, H))
    title = d.title(40)
    edit("a title field", "titles.setFields", title="40", titleRevision=title["titleRevision"], fields=[{"field": title["fields"][0]["field"], "text": "Precomposed"}])
    edit("a grade of a shared input", "grades.applyPreset", target="input", input="10", preset="warm")
    time.sleep(max(0, 14 - (time.monotonic() - START)))         # past the end of the clip and the keyframes, and a few slides
    still("the clip, the keys and the slides")
    # Both the renderer and the counters used by Designer must let go of
    # every saved picture and all source copies before the mark comes back.
    d.agent("scenes.setFlatten", {"scene": "2", "mode": "auto"}, "edit")
    end = time.monotonic() + 5
    while True:
        current, rows = reuse(d) or {}, metrics(d)
        if current.get("kept") == current.get("bytes") == rows.get("scenes.kept_bytes") == 0:
            break
        need(time.monotonic() < end, "switching off precompose kept pictures or bytes: %r, %r" % (current, rows.get("scenes.kept_bytes")))
        time.sleep(0.2)
    seen.append("all precompose memory released")
    d.agent("scenes.setFlatten", {"scene": "2", "mode": "precompose"}, "edit")
    still("the mark came back")
    last, rows = reuse(d), None         # the pictures come and go with the slides, so ask until some are held
    end = time.monotonic() + 10
    while not (rows := metrics(d)).get("scenes.kept_bytes"): need(time.monotonic() < end, "the statistics show no kept scene: %r" % {k: v for k, v in rows.items() if k.startswith("scenes")}); time.sleep(0.3)
    need(rows["scenes.kept_limit"] == 128 * MIB and rows["scenes.reused"] > 0 and rows["scenes.drawn"] > 0, "the statistics are %r" % rows)
    d.stop()
    one, two = pictures(whole_film(a)), pictures(whole_film(b))
    both = sorted(set(one) & set(two))
    need(len(both) >= 10 * RATE and len(both) >= .98 * max(len(one), len(two)), "%d and %d pictures, %d at the same time" % (len(one), len(two), len(both)))
    apart = [t for t in both if one[t] != two[t]]
    need(not apart, "%d of %d pictures differ, the first at %d ms" % (len(apart), len(both), apart[0] if apart else 0))
    changes = sum(one[p] != one[q] for p, q in zip(both, both[1:]))
    need(changes > 60, "only %d pictures differ from the one before" % changes)
    need(last["reused"] > last["drawn"] / 4, "the picture was drawn %(drawn)d times and shown again only %(reused)d times" % last)
    print("PASS %d recorded pictures of the marked scene are those of its twin, through %s" % (len(both), "; ".join(seen)), flush=True)
    print("   drawn %d times, shown again %d times; at most %.1f MiB held here" % (last["drawn"], last["reused"], held["bytes"] / MIB), flush=True)


def speed(turns):
    """Work of a frame, usual and 99 of 100, on one machine, the two ways in turn."""
    W, H, RATE = 1920, 1080, 60
    shows = [("without", new_show("without", W, H, RATE, False, False)), ("with", new_show("with", W, H, RATE, False, True))]
    got = {"without": [], "with": []}
    for turn in range(turns):
        for name, bundle in shows if turn % 2 == 0 else shows[::-1]:
            clip = ROOT + "/speed.mkv"
            if os.path.exists(clip): os.remove(clip)
            d = Daemon(P, bundle, "--record-program", clip, "--record-on-start")
            time.sleep(10)
            rows = [metrics(d)]
            for _ in range(5): time.sleep(4); rows.append(metrics(d))
            took = [sorted(r["show.work_" + k] for r in rows)[len(rows) // 2] / 1000 for k in ("p50", "p99")]
            late = rows[-1]["show.late"] - rows[0]["show.late"] + rows[-1]["show.skipped"] - rows[0]["show.skipped"]
            got[name].append(took)
            print("   %-7s  usual %5.2f ms, 99 of 100 %5.2f ms, %d late or skipped, kept %s" % (name, *took, late, rows[-1].get("scenes.kept_bytes")), flush=True)
            d.stop()
    middle = lambda name, k: sorted(v[k] for v in got[name])[turns // 2]
    print("PASS a 1080p60 scene of five layers, %d turns each: usual %.2f ms without the mark and %.2f with it, 99 of 100 %.2f and %.2f" % (
        turns, middle("without", 0), middle("with", 0), middle("without", 1), middle("with", 1)), flush=True)


os.makedirs(ROOT + "/home")
START = time.monotonic()
speed(int(os.environ["PRECOMPOSE_SPEED"])) if os.environ.get("PRECOMPOSE_SPEED") else same()
