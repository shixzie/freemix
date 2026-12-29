"""The run behind auto_key_daemon.sh."""
import base64, json, os, random, secrets, struct, subprocess, sys, time, zlib
from data_daemon import BIN, Daemon
from program_film import whole_film

W, H = 640, 360
RUN = os.environ["FM_WORK"] + "/autokey"
BUNDLE = RUN + "/show.freemix"
SKIN = (205, 150, 125)
BOX = (240, 100, 400, 360)                              # the block, in picture pixels
# The backing's colour at the left and at the right edge: no screen is lit evenly.
SCREENS = {"green": ((52, 190, 70), (34, 150, 52)), "blue": ((40, 70, 200), (28, 50, 160))}
LAYERS = {"green": 1, "blue": 2, "grey": 3}
RATE = 30
BACKDROP = (190, 60, 150)                               # behind the recorded scenes; no screen and no block is like it
NEUTRAL = dict(exposure=0, contrast=1000, saturation=1000, temperature=6500, tint=0)


class Plan:
    """What `Daemon` wants to know."""
    RUN, SECRETS = RUN, {}
    keys = {k: secrets.token_hex(24) for k in ("operator", "viewer", "admin")}
    daemons, said = [], []

    def fail(self, why):
        for d in self.daemons:
            if d.child.poll() is None: d.child.kill()
        sys.exit("  " + why)


P = Plan()


def need(ok, why):
    if not ok: P.fail(why)


def png(path, rgb):
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + rgb[y * W * 3:(y + 1) * W * 3] for y in range(H))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))


def screen(name):
    rnd, out = random.Random(name), bytearray()
    for y in range(H):
        for x in range(W):
            if name == "grey": c = (120, 120, 120)
            elif BOX[0] <= x < BOX[2] and BOX[1] <= y: out += bytes(SKIN); continue
            else: c = [a + (b - a) * x // W for a, b in zip(*SCREENS[name])]
            out += bytes(v + rnd.randint(-4, 4) for v in c)
    return bytes(out)


def new_show():
    os.makedirs(RUN + "/home")
    subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(BUNDLE + "/assets", exist_ok=True)
    for name in LAYERS: png("%s/assets/%s.png" % (BUNDLE, name), screen(name))
    with open(BUNDLE + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": 30, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    ident = (lambda n: n) if isinstance(p["inputs"][0]["id"], int) else (lambda n: {"value": n})
    need(len(p["inputs"]) >= 4, "a new project has fewer than four inputs")
    del p["inputs"][4:]
    p["input_audio_strips"] = p["input_audio_strips"][:4]
    kinds = [{"Scene": {"scene_id": ident(1)}}] + [{"Image": {"config": {"asset_uri": "asset://%s.png" % name}}} for name in LAYERS]
    for n, (row, kind) in enumerate(zip(p["inputs"], kinds)):
        need(row["id"] == ident(n + 1), "inputs are not numbered from 1"); row["kind"] = kind
    p["scenes"] = [{"id": ident(1), "name": "Scene 1", "background": {"red": 0, "green": 0, "blue": 0, "alpha": 255}, "animation": {"tracks": []},
                    "layers": [{"id": ident(n), "name": name, "source": {"Input": {"id": ident(n + 1)}}, "enabled": True,
                                "geometry": {"translation_x": 0, "translation_y": 0, "width": W, "height": H, "rotation": "Deg0", "tilt_millidegrees": 0, "anchor": {"x": 5000, "y": 5000}},
                                "opacity": 255, "z_order": n} for name, n in LAYERS.items()]}]
    # Scene 4 has the blue screen over the green one. Scene 2, drawn once ("Precompose"), and its unmarked twin 3 both show it,
    # so one key changes both on one frame. Input 30 shows scene 2 and goes on Program, input 31 shows scene 3.
    whole_screen = lambda n, source: {"id": ident(n), "name": "Layer %d" % n, "source": source, "enabled": True, "z_order": n, "geometry": {"translation_x": 0, "translation_y": 0, "width": W, "height": H}}
    colour = dict(zip(("red", "green", "blue"), BACKDROP), alpha=255)
    p["scenes"] += [{"id": ident(n), "name": "Scene %d" % n, "background": colour, "layers": [whole_screen(1, {"Scene": {"id": ident(4)}})]} for n in (2, 3)]
    p["scenes"].append({"id": ident(4), "name": "Keyed", "background": {"red": 0, "green": 0, "blue": 0, "alpha": 0},
                        "layers": [whole_screen(LAYERS[name], {"Input": {"id": ident(LAYERS[name] + 1)}}) for name in ("green", "blue")]})
    p["scene_flatten"] = [{"scene": ident(2), "mode": "Precompose"}]
    for n, scene in ((30, 2), (31, 3)):
        p["inputs"].append(dict(json.loads(json.dumps(p["inputs"][0])), id=ident(n), name="Input %d" % n, kind={"Scene": {"scene_id": ident(scene), "audio_source": None}}))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(p["input_audio_strips"][0])), input=ident(n)))
    p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": {"Input": {"input": ident(31)}}, "overlays": "Clean", "audio": "Master"})
    p["automix"].update(enabled=False)
    p["main_mix"] = {"desired_program": ident(30), "desired_preview": ident(2)}
    with open(BUNDLE + "/project.json", "w") as f: json.dump(whole, f)


def refused(d, args):
    time.sleep(.15)
    r = subprocess.run([BIN + "/freemix-cli", "agent", "call", "scenes.proposeKey", json.dumps(args), "--control", "127.0.0.1:%d" % d.control, "--grant", "graphics-read"],
                       stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=P.keys["admin"]))
    need(r.returncode, "a key was proposed: %s" % r.stdout[:300])
    return json.loads(r.stderr)["code"]


def propose(d, args):
    time.sleep(.15)                                     # the daemon takes only so many stills a second
    return d.agent("scenes.proposeKey", args)


def still(d, layer):
    time.sleep(.15)
    r = d.agent("grades.preview", dict(NEUTRAL, target="layer", scene="1", layer=str(layer), wipe=0))["picture"]
    w, h = r["width"], r["height"]
    done = subprocess.run(["ffmpeg", "-v", "error", "-f", "png_pipe", "-i", "-", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], input=base64.b64decode(r["base64"]), capture_output=True, check=True).stdout
    return w, h, [done[i:i + 3] for i in range(0, len(done), 3)]


def reuse(d): return json.loads(d.http("GET", "/api/media/status")[1]).get("scene_reuse") or {"kept": 0, "drawn": 0, "reused": 0}


def kept(d, what):
    """The marked scene stands still and its picture is shown again."""
    end, first = time.monotonic() + 15, reuse(d)["reused"]
    while True:
        now = reuse(d)
        if now["kept"] and now["reused"] > first + 5: return now
        need(time.monotonic() < end, "%s: the scene was not kept: %r" % (what, now)); time.sleep(.05)


def on_air(d):
    """Keys the recorded scene, the upper screen first."""
    for name in ("blue", "green"):
        time.sleep(1)
        where, before = {"scene": "4", "layer": str(LAYERS[name])}, kept(d, name)
        key = propose(d, where)["layerKey"]
        time.sleep(.3)
        need(reuse(d)["drawn"] == before["drawn"], "asking for a key had the marked scene drawn again")
        d.agent("scenes.setKey", dict(where, layerKey=key), "edit")
        need(kept(d, name + " keyed")["drawn"] > before["drawn"], "the %s key was accepted and the kept picture stayed" % name)
    time.sleep(1)


def decode(path, *how):
    return subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", *how], capture_output=True, check=True).stdout


def judge(name, path):
    """What the recording shows: the blue screen, then the green one, then the backdrop, with the block in front all along."""
    raw = decode(path, "-vf", "crop=200:%d:0:0,scale=1:1:flags=area" % H, "-f", "rawvideo", "-pix_fmt", "rgb24", "-")
    part = lambda s: [a + (b - a) * 100 / W for a, b in zip(*SCREENS[s])]
    looks, order = [part("blue"), part("green"), BACKDROP], []
    for i in range(0, len(raw), 3):
        off = [max(abs(a - b) for a, b in zip(raw[i:i + 3], look)) for look in looks]
        need(min(off) <= 8, "%s: picture %d shows %r, which is none of the three" % (name, i // 3, tuple(raw[i:i + 3])))
        order.append(off.index(min(off)))
    need(order == sorted(order), "%s: an old picture came back: %r" % (name, order))
    counts = [order.count(k) for k in range(3)]
    need(min(counts) >= RATE // 2, "%s: the three looks have %r pictures" % (name, counts))
    size = W * H * 3
    last = decode(path, "-f", "rawvideo", "-pix_fmt", "rgb24", "-")[-size:]
    off = lambda x, y, want: max(abs(a - b) for a, b in zip(last[(y * W + x) * 3:(y * W + x) * 3 + 3], want))
    # Four pixels at the block's edge are left out: the recording has half the colour lines.
    back = [off(x, y, BACKDROP) for y in range(H) for x in range(W) if not (BOX[0] - 4 <= x < BOX[2] + 4 and y >= BOX[1] - 4)]
    front = [off(x, y, SKIN) for y in range(BOX[1] + 4, H) for x in range(BOX[0] + 4, BOX[2] - 4)]
    left = sum(v > 12 for v in back) / len(back)
    need(left < .002, "%s: %.2f %% of the backing is in the last recorded picture" % (name, 100 * left))
    need(sum(v > 12 for v in front) / len(front) < .002, "%s: the recorded block is up to %d codes off" % (name, max(front)))
    print("PASS recorded, %s: %d pictures of the blue screen, %d of the green, %d keyed; in the last %.3f %% of the backing is left, the block is at most %d codes off" % (name, *counts, 100 * left, max(front)), flush=True)


def twins(a, b):
    """Picture for picture, by their times."""
    one, two = ({int(r.split(",")[2]): r.split(",")[5].strip() for r in decode(p, "-f", "framemd5", "-").decode().splitlines() if not r.startswith("#")} for p in (a, b))
    both = sorted(set(one) & set(two))
    need(len(both) >= .98 * max(len(one), len(two)) and len(both) >= 3 * RATE, "%d and %d pictures, %d at the same time" % (len(one), len(two), len(both)))
    apart = [t for t in both if one[t] != two[t]]
    need(not apart, "%d of %d pictures of the marked scene differ from its twin" % (len(apart), len(both)))
    print("PASS all %d recorded pictures of the scene drawn once are those of its twin" % len(both), flush=True)


def main():
    os.makedirs(RUN); new_show()
    marked, plain = RUN + "/marked.mkv", RUN + "/plain.mkv"
    d = Daemon(P, BUNDLE, "--record-program", marked, "--record-program-2", plain, "--record-output-2", "2", "--record-on-start")
    on_air(d)
    base = d.agent("show.get", {})["revision"]
    for name, layer in list(LAYERS.items())[:2]:
        where = {"scene": "1", "layer": str(layer)}
        found = propose(d, where)
        key = found["layerKey"]
        middle = [(a + b) / 2 for a, b in zip(*SCREENS[name])]
        away = max(abs(key[c] - m) for c, m in zip(("red", "green", "blue"), middle))
        need(key["kind"] == "chroma" and away <= 12, "%s: the proposed colour is %r" % (name, key))
        need(key["refinement"]["despill"] == name, "%s: despill is %r" % (name, key["refinement"]))
        share = 1000 - 1000 * (BOX[2] - BOX[0]) * (BOX[3] - BOX[1]) / (W * H)
        need(abs(found["coverage"] - share) < 25, "%s: the backing fills %d of 1000, not %d" % (name, found["coverage"], share))
        need(d.agent("show.get", {})["revision"] == base, "asking for a key changed the show")
        patch = propose(d, dict(where, sample={"x": 0, "y": 0, "width": 200, "height": 1000}))
        need(patch["coverage"] > 980, "%s: a patch of nothing but backing has %d" % (name, patch["coverage"]))
        d.agent("scenes.setKey", dict(where, layerKey=key), "edit")
        base = d.agent("show.get", {})["revision"]
        w, h, seen = still(d, layer)
        inside = lambda x, y, m: BOX[0] + m <= x * W / w < BOX[2] - m and BOX[1] + m <= y * H / h
        outside = lambda x, y, m: not (BOX[0] - m <= x * W / w < BOX[2] + m and BOX[1] - m <= y * H / h)
        # Where the backing was, the still's grey checkerboard shows.
        back = [max(c) - min(c) for i, c in enumerate(seen) if outside(i % w, i // w, 6)]
        front = [max(abs(a - b) for a, b in zip(c, SKIN)) for i, c in enumerate(seen) if inside(i % w, i // w, 6)]
        left = sum(v > 3 for v in back) / len(back)
        need(left < .002, "%s: %.2f %% of the backing is still there" % (name, 100 * left))
        need(max(front) <= 2, "%s: the block is up to %d codes off" % (name, max(front)))
        print("PASS %s: colour within %.0f codes of the middle of the screen, %.3f %% of the backing left, the block at most %d codes off" % (name, away, 100 * left, max(front)), flush=True)
    codes = [refused(d, {"scene": "1", "layer": "3"}), refused(d, {"scene": "1", "layer": "77"})]
    need(codes == ["conflict", "not_found"], "the refusals say %r" % codes)
    print("PASS a grey picture (%s) and a missing layer (%s) are refused" % tuple(codes), flush=True)
    d.stop()
    judge("drawn once", whole_film(marked)); judge("its twin", whole_film(plain)); twins(marked, plain)


try: main()
finally:
    for d in P.daemons:
        if d.child.poll() is None: d.child.kill()
for said in P.said: need(not any(k in said for k in P.keys.values()), "a token is in an answer")
