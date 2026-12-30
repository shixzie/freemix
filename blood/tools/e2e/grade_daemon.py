"""The run behind grade_daemon.sh."""
import base64, hashlib, json, math, os, random, re, secrets, struct, subprocess, sys, time, zlib
from data_daemon import BIN, Daemon
from program_film import whole_film

# --large is four times the pixels, enough for the daemon to draw a whole grade by one table (grade_bake.blood).
LARGE = "--large" in sys.argv
W, H, SIDE, COLS, ROWS = (1280, 720, 64, 20, 10) if LARGE else (640, 360, 32, 20, 10)
LOW = ROWS * SIDE                                       # below the chart run the markers
F0, STEP, CURVES = 900, 24, 21                          # show frames: the keys begin 30 s into the show
RUN = os.environ["FM_WORK"] + "/grade"
BUNDLE = RUN + "/show.freemix"
KEYED, HAND, CHART = 1, 2, 1                             # scenes, and the layer with the chart in both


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


def ffmpeg(*args, data=None):
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", *args] if data is None else ["ffmpeg", "-v", "error", *args], input=data, capture_output=True)
    if r.returncode: P.fail("ffmpeg %s: %s" % (" ".join(args)[:200], r.stderr.decode()[-500:]))
    return r.stdout


def png(path, w, h, rgb):
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + rgb[y * w * 3:(y + 1) * w * 3] for y in range(h))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))


# ---- the show ---------------------------------------------------------------
random.seed(19)
PATCHES = [(v, v, v) for v in range(0, 256, 15)] + [tuple(255 if n >> k & 1 else 0 for k in range(3)) for n in range(1, 7)]
PATCHES += [tuple(random.randrange(16, 240) for _ in range(3)) for _ in range(COLS * ROWS - len(PATCHES))]


def new_show():
    os.makedirs(RUN + "/home")
    subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(BUNDLE + "/assets/looks", exist_ok=True)
    line = [b"".join(bytes(PATCHES[r * COLS + c]) * SIDE for c in range(COLS)) * SIDE for r in range(ROWS)]
    png(BUNDLE + "/assets/chart.png", W, H, b"".join(line) + bytes(W * (H - ROWS * SIDE) * 3))
    png(BUNDLE + "/assets/white.png", W, H, b"\xff" * (W * H * 3))
    with open(BUNDLE + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": 30, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    ident = (lambda n: n) if isinstance(p["inputs"][0]["id"], int) else (lambda n: {"value": n})
    image = lambda name: {"Image": {"config": {"asset_uri": "asset://%s.png" % name}}}
    need(len(p["inputs"]) >= 4, "a new project has fewer than four inputs")
    del p["inputs"][4:]
    p["input_audio_strips"] = p["input_audio_strips"][:4]
    for n, (row, kind) in enumerate(zip(p["inputs"], [{"Scene": {"scene_id": ident(KEYED)}}, {"Scene": {"scene_id": ident(HAND)}}, image("chart"), image("white")])):
        need(row["id"] == ident(n + 1), "inputs are not numbered from 1"); row["kind"] = kind

    def layer(number, source, x, y, w, h):
        return {"id": ident(number), "name": "Layer %d" % number, "source": {"Input": {"id": ident(source)}}, "enabled": True,
                "geometry": {"translation_x": x, "translation_y": y, "width": w, "height": h, "rotation": "Deg0", "tilt_millidegrees": 0, "anchor": {"x": 5000, "y": 5000}},
                "opacity": 255, "z_order": number}
    # Marker 2 is a pixel further on every frame, marker 3 every 513 frames: together, the frame of the show.
    # Positions between keys are cut to whole pixels, and only a ramp over a power of two is exact there.
    fine = [{"frame": 513 * n + a, "value": a} for n in range(30) for a in (0, 512)]
    coarse = [{"frame": 513 * n + a, "value": 20 * n} for n in range(30) for a in (0, 512)]
    p["scenes"] = [{"id": ident(n), "name": "Scene %d" % n, "background": {"red": 0, "green": 0, "blue": 0, "alpha": 255},
                    "layers": [layer(CHART, 3, 0, 0, W, H), layer(2, 4, 0, LOW + 2, 10, 10), layer(3, 4, 0, LOW + 14, 10, 10), layer(4, 4, 620, LOW + 26, 10, 10)],
                    "animation": {"tracks": [{"layer": ident(k), "property": "x", "keyframes": t} for k, t in ((2, fine), (3, coarse))]}} for n in (KEYED, HAND)]
    p["main_mix"] = {"desired_program": ident(1), "desired_preview": ident(2)}
    with open(BUNDLE + "/project.json", "w") as f: json.dump(whole, f)


# ---- LUT files --------------------------------------------------------------
def cube(kind, size, entries, head="", eol="\n", note=""):
    lines = ["# made by grade_daemon.py", 'TITLE "a look"', "LUT_%s_SIZE %d" % (kind, size)] + ([head] if head else []) + [""]
    for n, e in enumerate(entries):
        if note and n % 97 == 0: lines.append("# " + note)
        lines.append("%.6f %.6f %.6f" % e)
    return (eol.join(lines) + eol).encode()


def grid(size, f): return [f(r / (size - 1), g / (size - 1), b / (size - 1)) for b in range(size) for g in range(size) for r in range(size)]


def film(r, g, b):
    y = .2126 * r + .7152 * g + .0722 * b
    return tuple(min(1., max(0., v)) for v in (r ** .8 * .9 + .1 * g * b + .02, g * g * .5 + y * .45, .1 + .8 * b ** 1.3 + .1 * r * (1 - g)))


HARD = [(.05, .1, .2), (.9, .2, .1), (.3, .95, .1), (.7, .6, .1), (.2, .1, .9), (.95, .1, .6), (.1, .7, .9), (1., .9, .8)]
LUTS = {   # name: (kind, file)
    "one-2": ("1D", cube("1D", 2, [(.1, 0., .05), (.9, .8, 1.)], note="a comment inside")),
    "one-1024": ("1D", cube("1D", 1024, [(x ** .7, x ** 1.4, .5 - .5 * math.cos(math.pi * x)) for x in (n / 1023 for n in range(1024))], "DOMAIN_MIN 0 0 0\nDOMAIN_MAX 1 1 1")),
    "one-wide": ("1D", cube("1D", 65, [(math.sqrt(n / 64), (n / 64) ** .4, n / 64) for n in range(65)], "DOMAIN_MIN 0 0 0\nDOMAIN_MAX 2 2 2")),
    "three-2": ("3D", cube("3D", 2, HARD)),
    "three-17": ("3D", cube("3D", 17, grid(17, film), eol="\r\n", note="CRLF, with comments between the rows")),
    "three-33": ("3D", cube("3D", 33, grid(33, lambda r, g, b: film(b, r, g)))),
    "three-65": ("3D", cube("3D", 65, grid(65, lambda r, g, b: film(g, b, r)))),
}
# What is wrong with each file, and the word its refusal must carry.
BAD = {
    "short": ("lut_truncated", cube("3D", 17, grid(17, film)[:-1])), "long": ("lut_extra_values", cube("1D", 4, [(0., 0., 0.)] * 5)),
    "one-row": ("lut_size", cube("1D", 1, [(0., 0., 0.)])), "too-big": ("lut_grid", b"LUT_3D_SIZE 66\n0 0 0\n"),
    "not-a-number": ("lut_not_finite", b"LUT_1D_SIZE 2\n0 0 0\nnan 1 1\n"), "words": ("lut_row", b"LUT_1D_SIZE 2\n0 0 0\none 1 1\n"),
    "domain": ("lut_domain", b"LUT_1D_SIZE 2\nDOMAIN_MIN 1 1 1\nDOMAIN_MAX 0 0 0\n0 0 0\n1 1 1\n"), "empty": ("lut_no_size", b""),
    "binary": ("lut_unknown_format", bytes(range(256)) * 8),
}


def through(name, how):
    """The patches after FFmpeg's own filter, 0 to 255 with fractions."""
    kind, body = LUTS[name]
    path = "%s/ref-%s.cube" % (RUN, name)
    open(path, "wb").write(body)
    text = "lut%s=file=%s:interp=%s" % (kind.lower(), path, how)
    raw = ffmpeg("-f", "rawvideo", "-pix_fmt", "gbrpf32le", "-s", "%dx1" % len(PATCHES), "-i", "-", "-vf", text, "-f", "rawvideo", "-pix_fmt", "gbrpf32le", "-",
                 data=struct.pack("<%df" % (3 * len(PATCHES)), *(p[k] / 255 for k in (1, 2, 0) for p in PATCHES)))
    v, n = struct.unpack("<%df" % (3 * len(PATCHES)), raw), len(PATCHES)
    return [(255 * v[2 * n + i], 255 * v[i], 255 * v[n + i]) for i in range(n)]


# ---- CDL --------------------------------------------------------------------
CDLS = [((1.2, .9, 1.05), (.02, -.03, .04), (1.1, .8, 1.3), .8), ((.6, 1.5, 1.), (0., 0., 0.), (1., 1., 1.), 1.), ((1., 1., 1.), (-.1, .1, .05), (2.2, 1., .45), 1.7)]


def cdl_xml(c):
    row = lambda v: " ".join("%g" % x for x in v)
    return ('<ColorCorrection id="shot"><SOPNode><Slope>%s</Slope><Offset>%s</Offset><Power>%s</Power></SOPNode><SatNode><Saturation>%g</Saturation></SatNode></ColorCorrection>'
            % (row(c[0]), row(c[1]), row(c[2]), c[3]))


def asc(c, rgb):
    """ASC CDL 1.2: out = clamp(in * slope + offset) ** power, then saturation about Rec. 709 luma."""
    v = [min(1., max(0., x / 255 * s + o)) ** p for x, s, o, p in zip(rgb, *c[:3])]
    y = .2126 * v[0] + .7152 * v[1] + .0722 * v[2]
    return tuple(255 * min(1., max(0., y + c[3] * (x - y))) for x in v)


def asc_free(c, rgb):
    """The same without its clamps."""
    v = [x / 255 * s + o for x, s, o in zip(rgb, *c[:2])]
    v = [x ** p if x > 0 else x for x, p in zip(v, c[2])]
    y = .2126 * v[0] + .7152 * v[1] + .0722 * v[2]
    return tuple(255 * (y + c[3] * (x - y)) for x in v)


def asc_open(c, rgb):
    """As a show in linear light grades: only what is recorded is held to 0..1."""
    return tuple(min(255., max(0., x)) for x in asc_free(c, rgb))


# Three for three places in a row. Rounding between them in 8 bits costs at most 1.4 codes, by calculation, and in any
# other order the chart is 2.0 to 6.5 codes off on average and 9 to 45 at most.
MILD = [((.8, 1.1, 1.), (.05, 0., -.04), (1., 1.2, 1.), 1.1), ((1., .85, 1.1), (0., .08, -.05), (.9, 1., 1.), 1.2), CDLS[0]]


def in_turn(*row):
    """The chart after each of these CDLs, the first one first."""
    step, out = asc_free if "--linear" in sys.argv else asc, []
    for p in PATCHES:
        for c in row: p = step(c, p)
        out.append(tuple(min(255., max(0., float(x))) for x in p))
    return out


def black_white(p):
    """The built-in look `bw` (builtin_presets in pkgs/color/grade_model.blood): contrast 1.1 about the middle, then no colour."""
    y = .2126 * p[0] + .7152 * p[1] + .0722 * p[2]
    return (min(255., max(0., (y - 127.5) * 1.1 + 127.5)),) * 3


def ocio(c):
    try: import PyOpenColorIO as O
    except ImportError: return None
    t = O.CDLTransform(); t.setSlope(c[0]); t.setOffset(c[1]); t.setPower(c[2]); t.setSat(c[3])
    t.setStyle(O.CDL_NO_CLAMP if "--linear" in sys.argv else O.CDL_ASC)
    cpu = O.Config.CreateRaw().getProcessor(t).getDefaultCPUProcessor()
    return [tuple(255 * min(1., max(0., v)) for v in cpu.applyRGB([x / 255 for x in p])) for p in PATCHES], O.GetVersion()


# ---- curves, from their published formulas ----------------------------------
def curve(n, t):
    names = "linear smoothstep quad_in quad_out quad_io cubic_in cubic_out cubic_io sine_in sine_out sine_io expo_in expo_out expo_io back_in back_out back_io elastic_in elastic_out elastic_io hold".split()
    kind = names[n]
    if kind == "linear": return t
    if kind == "smoothstep": return t * t * (3 - 2 * t)
    if kind == "hold": return 0.
    if kind.endswith("_out"): return 1 - ease_in(kind[:-4], 1 - t)
    if kind.endswith("_io"):
        k = kind[:-3]
        return ease_in(k, 2 * t, True) / 2 if t < .5 else 1 - ease_in(k, 2 - 2 * t, True) / 2
    return ease_in(kind[:-3], t)


def ease_in(k, t, both=False):
    if k == "quad": return t * t
    if k == "cubic": return t ** 3
    if k == "sine": return 1 - math.cos(t * math.pi / 2)
    if k == "expo": return (2 ** (10 * t - 10) - 2 ** -10) / (1 - 2 ** -10)     # stretched to meet 0 and 1
    if k == "back":
        c = 1.25 * (1.525 if both else 1)
        return (c + 1) * t ** 3 - c * t * t
    if both: return 2 ** (10 * t - 10) * -math.sin((10 * t - 11.125) * math.tau / 4.5)
    return 2 ** (10 * t - 10) * -math.sin((10 * t - 10.75) * math.tau / 3)


LAST = F0 + STEP * CURVES
SWING = [(-700, 500)[n % 2] + 10 * n for n in range(CURVES + 1)]
TRACKS = {  # property: (keys, whether it moves in its logarithm)
    "grade_exposure": ([(F0 + STEP * n, SWING[n], n if n < CURVES else 0) for n in range(CURVES + 1)], False),
    "grade_gain": ([(F0, 800_000, 10), (LAST, 1_300_000, 0)], True),
    "grade_power_red": ([(F0, 700_000, 0), (LAST, 1_500_000, 0)], True),
    "grade_lift_green": ([(F0, 0, 0), (LAST, 60_000, 0)], False),
    "grade_offset_blue": ([(F0, -40_000, 20), (F0 + 250, 30_000, 20)], False),
    "grade_saturation": ([(F0, 1_300, 2), (LAST, 500, 0)], False),
    "grade_temperature": ([(F0, 6_500, 6), (LAST, 4_800, 0)], False),
    "grade_lut_mix": ([(F0, 0, 1), (LAST, 1_000, 0)], False),
}


def value(name, frame):
    keys, ratio = TRACKS[name]
    if frame <= keys[0][0]: return keys[0][1]
    for a, b in zip(keys, keys[1:]):
        if frame < b[0]:
            t = curve(a[2], (frame - a[0]) / (b[0] - a[0]))
            v = a[1] * (b[1] / a[1]) ** t if ratio else a[1] + (b[1] - a[1]) * t
            return int(math.floor(abs(v) + .5)) * (1 if v >= 0 else -1)
    return keys[-1][1]


def wheels(gain=1_000_000, power_red=1_000_000, lift_green=0, offset_blue=0):
    flat = lambda v, **more: dict({"master": v, "red": v if v == 0 else 1_000_000, "green": v if v == 0 else 1_000_000, "blue": v if v == 0 else 1_000_000}, **more)
    out = {"lift": flat(0, green=lift_green), "power": flat(1_000_000, red=power_red), "gain": flat(1_000_000), "offset": flat(0, blue=offset_blue), "saturation": 1_000_000}
    out["gain"]["master"] = gain
    return out


NEUTRAL = {"exposure": 0, "contrast": 1000, "saturation": 1000, "temperature": 6500, "tint": 0}
BASE = {"contrast": 1100, "tint": 30, "curves": {"master": "0,0 4000,3400 10000,10000"}}
if LARGE: BASE["hueCurves"] = {"hue_saturation": "300,200 2100,-200", "luma_saturation": "0,-300 3000,0"}      # every step at once


def by_hand(frame, lut):
    v = {k: value(k, frame) for k in TRACKS}
    return dict(NEUTRAL, **BASE, exposure=v["grade_exposure"], saturation=v["grade_saturation"], temperature=v["grade_temperature"], lut=lut, lutMix=v["grade_lut_mix"],
                wheels=wheels(v["grade_gain"], v["grade_power_red"], v["grade_lift_green"], v["grade_offset_blue"]))


# ---- the daemon -------------------------------------------------------------
def layer_of(scene): return {"target": "layer", "scene": str(scene), "layer": str(CHART)}


def write(d, method, args):
    return d.agent(method, args, "edit")


def take(d, number):
    now = d.agent("show.get", {})
    if now["desiredProgram"] == str(number): return
    if now["desiredPreview"] != str(number): d.agent("switcher.preview", {"input": str(number)}, "switch")
    d.agent("switcher.cut", {}, "switch")


def refused(d, method, args):
    now = d.agent("show.get", {}); d.serial += 1
    args = dict(args, project=now["project"], log=now["log"], revision=now["revision"], retryKey="no-%d-%d" % (d.port, d.serial))
    r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % d.control, "--project", now["project"], "--grant", "edit"],
                       stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=P.keys["admin"]))
    need(r.returncode, "%s was accepted: %s" % (method, r.stdout[:300]))
    need(d.agent("show.get", {})["revision"] == now["revision"], "a refused %s changed the show" % method)
    return json.loads(r.stderr).get("reason")


def stored(): return sorted(os.listdir(BUNDLE + "/assets/luts")) if os.path.isdir(BUNDLE + "/assets/luts") else []


def sample(d, n, values):
    """Sample `n`: the grade first, then the marker that says it is there."""
    write(d, "grades.set", dict(layer_of(HAND), **values))
    mark(d, n)


def mark(d, n):
    write(d, "scenes.setGeometry", {"scene": str(HAND), "layer": "4", "geometry": {"x": 8 * n, "y": LOW + 26, "width": 10, "height": 10, "quarterTurns": 0, "tiltMillidegrees": 0, "anchorX": 5000, "anchorY": 5000}})
    time.sleep(.35)


def recording(name):
    """Every frame's (index, show frame, sample)"""
    # Grey first: a 4:2:0 picture can only be cut at even lines.
    strip = lambda y: ffmpeg("-i", name, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "format=gray,crop=%d:1:0:%d" % (W, y), "-f", "rawvideo", "-")
    raw, low, mark, out = strip(LOW + 7), strip(LOW + 19), strip(LOW + 31), []

    def at(data, i):
        row = data[i * W:(i + 1) * W]
        lit = [x for x in range(W) if row[x] > 190]
        return (lit[0] + lit[-1] - 9) / 2 if lit and lit[-1] - lit[0] < 14 else None
    for i in range(len(raw) // W):
        a, b, c = at(raw, i), at(low, i), at(mark, i)
        if a is None or b is None or c is None: continue
        # A picture that was cut or mixed between two times has no clean marker.
        if abs(c / 8 - round(c / 8)) > .15 or abs(b / 20 - round(b / 20)) > .06: c = None
        out.append((i, round(a) + 513 * round(b / 20), None if c is None or c >= 600 else round(c / 8)))
    return out


def patches(name, wanted):
    """{frame index: the mean colour of the middle of every patch}"""
    wanted, out = sorted(set(wanted)), {}
    for some in (wanted[i:i + 60] for i in range(0, len(wanted), 60)):
        raw = ffmpeg("-i", name, "-map", "0:v:0", "-vf", "select='%s',crop=%d:%d:0:0,scale=in_color_matrix=bt709:in_range=limited:flags=accurate_rnd+full_chroma_int+full_chroma_inp,format=rgb24"
                     % ("+".join("eq(n\\,%d)" % n for n in some), W, ROWS * SIDE), "-fps_mode", "passthrough", "-f", "rawvideo", "-")
        size = W * ROWS * SIDE * 3
        need(len(raw) == size * len(some), "%d of %d frames of the recording could be read" % (len(raw) // size, len(some)))
        for k, n in enumerate(some): out[n] = middles(raw[k * size:(k + 1) * size], W, SIDE, 10)
    return out


def middles(rgb, width, side, inner):
    lead, got = (side - inner) // 2, []
    for r in range(ROWS):
        for c in range(COLS):
            total = [0, 0, 0]
            for y in range(inner):
                at = ((r * side + lead + y) * width + c * side + lead) * 3
                row = rgb[at:at + inner * 3]
                for k in range(3): total[k] += sum(row[k::3])
            got.append(tuple(t / inner ** 2 for t in total))
    return got


def off(a, b):
    d = [abs(x - y) for p, q in zip(a, b) for x, y in zip(p, q)]
    return sum(d) / len(d), max(d)


def say(text): print("   " + text, flush=True)


def passed(text): print("PASS " + text, flush=True)


# A recording is 8-bit limited-range 4:2:0 H.264: a code of it is 1.2 codes of RGB, more in blue.
MEAN, MOST = 1.0, 5.0


def judge(what, got, want, mean=MEAN, most=MOST):
    m, x = off(got, want)
    need(m <= mean and x <= most, "%s: mean %.2f and at most %.2f codes off; allowed are %.1f and %.1f" % (what, m, x, mean, most))
    return m, x


def main(linear):
    os.makedirs(RUN); new_show()
    more = ["--linear-video"] if linear else []
    first, clip = RUN + "/rec/keys.mkv", RUN + "/rec/hand.mkv"; os.mkdir(RUN + "/rec")
    d = Daemon(P, BUNDLE, "--record-program", first, "--record-on-start", *more)

    for name, (_, body) in LUTS.items():
        open("%s/assets/looks/%s.cube" % (BUNDLE, name), "wb").write(body)
        write(d, "grades.importLut", {"name": name, "asset": "asset://looks/%s.cube" % name})
    held = {row["name"]: row for row in d.agent("grades.luts", {})["luts"]}
    need(sorted(held) == sorted(LUTS), "the show has %r" % held)
    hashes = {name: hashlib.sha256(body).hexdigest() + ".cube" for name, (_, body) in LUTS.items()}
    need(stored() == sorted(hashes.values()), "assets/luts holds %r" % stored())
    for name, (_, body) in LUTS.items(): need(open("%s/assets/luts/%s" % (BUNDLE, hashes[name]), "rb").read() == body, name + " was not kept as it was")
    passed("%d LUTs of 2 to 1024 points and 2 to 65 a side, with comments, CRLF and domains, are kept as assets/luts/<sha256>.cube" % len(LUTS))
    codes = {}
    for name, (word, body) in BAD.items():
        open("%s/assets/looks/bad-%s.cube" % (BUNDLE, name), "wb").write(body)
        codes[name] = refused(d, "grades.importLut", {"name": name, "asset": "asset://looks/bad-%s.cube" % name})
    codes["no file"] = refused(d, "grades.importLut", {"name": "none", "asset": "asset://looks/none.cube"})
    os.symlink("/etc/passwd", BUNDLE + "/assets/looks/link.cube"); codes["a link"] = refused(d, "grades.importLut", {"name": "link", "asset": "asset://looks/link.cube"})
    need(stored() == sorted(hashes.values()), "a refused file was kept")
    words = dict({name: word for name, (word, _) in BAD.items()}, **{"no file": "unknown_asset", "a link": "lut_link"})
    need(codes == words, "the refusals say %r, not %r" % (codes, words))
    passed("refused without a trace: " + ", ".join("%s (%s)" % row for row in codes.items()))

    # Keys with every curve, on the layer of scene 1.
    look = held["three-17"]["lut"] if "lut" in held["three-17"] else held["three-17"]["id"]
    ids = {name: row.get("lut", row.get("id")) for name, row in held.items()}
    write(d, "grades.set", dict(layer_of(KEYED), **dict(NEUTRAL, **BASE, lut=look)))
    write(d, "animation.setTracks", {"owner": "scene", "id": str(KEYED), "tracks": [{"target": str(CHART), "property": k, "keys": [list(x) for x in v[0]]} for k, v in TRACKS.items()]})
    time.sleep((LAST + 30) / 30 - 1)
    d.stop()
    by_time = {}
    for i, f, _ in recording(whole_film(first)): by_time.setdefault(f, i)
    drawn = [f for f in range(F0, LAST) if f in by_time]
    say("%d of the %d keyed frames were drawn and recorded" % (len(drawn), LAST - F0))
    need(len(drawn) > .9 * (LAST - F0), "the daemon left out too many frames")
    # A frame the daemon was too busy to draw is not in the recording: take the drawn one nearest to it.
    times = [min(drawn, key=lambda f: abs(f - F0 - STEP * n - k)) for n in range(CURVES) for k in (6, 17)]
    for n, f in enumerate(times): need(0 < (f - F0) % STEP and (f - F0) // STEP == n // 2 and f not in times[:n], "too few frames were drawn: %r" % drawn)

    d = Daemon(P, BUNDLE, "--record-program", clip, "--record-on-start", *more)
    take(d, HAND)
    plan = [("keys at %d" % f, by_hand(f, look)) for f in times]
    plan += [(name, dict(NEUTRAL, lut=ids[name])) for name in LUTS]
    plan += [("cdl %d" % n, dict(NEUTRAL, cdl=cdl_xml(c))) for n, c in enumerate(CDLS)]
    need(len(plan) <= 74, "too many samples for the marker")
    for n, (_, values) in enumerate(plan): sample(d, n, values)
    keyed_values(d)
    steps = [still(d, values) for _, values in plan[:len(times)]] if LARGE else []
    preview(d, ids, plan)
    # What stays on through the restarts.
    write(d, "grades.set", dict(layer_of(HAND), **dict(NEUTRAL, lut=ids["three-33"])))
    write(d, "grades.set", dict(layer_of(KEYED), **NEUTRAL))
    write(d, "grades.removeLut", {"lut": ids["one-2"]})
    d.stop()

    by_sample = {}
    for i, _, n in recording(whole_film(clip)):
        if n is not None: by_sample.setdefault(n, []).append(i)
    for n, (name, _) in enumerate(plan): need(len(by_sample.get(n, [])) >= 4, "sample %s is not in the recording" % name)
    keyed, got = patches(first, [by_time[f] for f in times]), patches(clip, [by_sample[n][2] for n in range(len(plan))])
    got = [got[by_sample[n][2]] for n in range(len(plan))]
    far, worst, bend = [], (0, 0), {}
    for n, f in enumerate(times):
        # The same encoder made both, so only its noise on a moving picture is allowed.
        m, x = judge("curve %d at show frame %d" % ((f - F0) // STEP, f), keyed[by_time[f]], got[n], .3, 4.)
        far.append(m); worst = max(worst, (x, f))
        k = (f - F0) // STEP
        line = SWING[k] + (SWING[k + 1] - SWING[k]) * (f - F0 - STEP * k) / STEP
        bend[k] = max(bend.get(k, 0), abs(value("grade_exposure", f) - line))
    say("keyed against hand-set, %d times over %d curves: mean %.3f codes, at most %.2f (show frame %d)" % (len(times), CURVES, sum(far) / len(far), worst[0], worst[1]))
    if LARGE:
        # The agent's still is too small for a table: it shows the steps one by one.
        rows = [judge("keys at %d, by the table and by the steps" % f, got[n], steps[n]) for n, f in enumerate(times)]
        say("the recorded picture against the still made without a table, %d times: mean %.3f codes, at most %.2f" % (len(rows), sum(m for m, _ in rows) / len(rows), max(x for _, x in rows)))
    # A curve drawn as a straight line must not pass: see what that would look like at its samples.
    least = min(bend[k] for k in range(1, CURVES))
    k = min(range(1, CURVES), key=bend.get)
    say("a straight line in place of a curve would be at least %d thousandths of a stop off (curve %d)" % (least, k))
    need(least >= 60, "a sample cannot tell a curve from a line")
    near = patches(first, [by_time[f] + 2 for f in times[:2]])
    shift = min(off(near[by_time[f] + 2], got[n])[0] for n, f in enumerate(times[:2]))
    say("the picture two frames, or 101 thousandths of a stop, later is %.2f codes off" % shift)
    need(shift > 2, "the comparison is blind")
    passed("a layer graded by keys with every curve kind is recorded as the same values set by hand")

    for n in range(len(times), len(plan)):
        name, picture = plan[n][0], got[n]
        if name in LUTS and LUTS[name][0] == "1D":
            say("%s against FFmpeg lut1d (linear, its default): mean %.3f, at most %.2f" % ((name,) + judge(name, picture, through(name, "linear"))))
        elif name in LUTS:
            tetra, tri = judge(name, picture, through(name, "tetrahedral")), off(picture, through(name, "trilinear"))
            say("%s against FFmpeg lut3d, tetrahedral (its default): mean %.3f, at most %.2f; trilinear: mean %.3f, at most %.2f" % ((name,) + tetra + tri))
            if name == "three-2": need(tri[1] > 4 * MOST, "the hard cube does not tell the two ways apart")
        else:
            c = CDLS[int(name[4:])]
            form, way = (asc_open, "ASC formula without clamps") if "--linear" in sys.argv else (asc, "ASC formula")
            say("%s against the %s: mean %.3f, at most %.2f" % ((name, way) + judge(name, picture, [form(c, p) for p in PATCHES])))
            if os.environ.get("GRADE_OCIO") == "0": say("OpenColorIO was left out by GRADE_OCIO=0"); continue
            need(ocio(c) is not None, "OpenColorIO is missing (GRADE_OCIO=0 leaves it out)")
            other, version = ocio(c)
            say("%s against OpenColorIO %s: mean %.3f, at most %.2f" % ((name, version) + judge(name, picture, other)))
    passed("every LUT looks as in FFmpeg, 3D ones tetrahedral, and every CDL as the ASC formula")
    places(more, ids)
    restarts(more, hashes, ids)


def still(d, values):
    time.sleep(.15)                                     # the daemon takes only so many a second
    r = d.agent("grades.preview", dict(layer_of(HAND), **values, wipe=0))["picture"]
    need((r["width"], r["height"]) == (160, 90), "the still is %rx%r" % (r["width"], r["height"]))
    return middles(ffmpeg("-f", "png_pipe", "-i", "-", "-f", "rawvideo", "-pix_fmt", "rgb24", "-", data=base64.b64decode(r["base64"])), 160, 8, 2)


def scope(count, most):
    return [0 if v == 0 else int(48 + 207 * math.sqrt(v / most)) for v in count]


def preview(d, ids, plan):
    """The agent's still and scopes against the picture itself."""
    draft = dict(NEUTRAL, lut=ids["three-2"])
    write(d, "grades.set", dict(layer_of(HAND), **dict(NEUTRAL, cdl=cdl_xml(CDLS[0]))))
    want = {"saved": [asc(CDLS[0], p) for p in PATCHES], "draft": through("three-2", "tetrahedral")}

    def ask(**more):
        time.sleep(.15)
        r = d.agent("grades.preview", dict(layer_of(HAND), **draft, **more))
        body = base64.b64decode(r["picture"]["base64"])
        w, h = r["picture"]["width"], r["picture"]["height"]
        return r, ffmpeg("-f", "png_pipe", "-i", "-", "-f", "rawvideo", "-pix_fmt", "rgb24", "-", data=body), w, h
    for side, wipe in (("draft", 0), ("saved", 1000)):
        r, rgb, w, h = ask(wipe=wipe, scopes=side)
        need((w, h) == (160, 90) and len(rgb) == w * h * 3, "the still is %dx%d" % (w, h))
        m, x = off(middles(rgb, w, 8, 2), want[side])
        need(m < .6 and x <= 1.5, "the %s still is %.2f and at most %.2f codes off" % (side, m, x))
        pixels = [rgb[i:i + 3] for i in range(0, len(rgb), 3)]
        # The scopes give luma as the signal carries it: Rec. 709, 16 to 235.
        luma = [int(16 + 219 / 255 * (.2126 * p[0] + .7152 * p[1] + .0722 * p[2]) + .5) for p in pixels]
        counts = {}
        for name, codes in (("red", rgb[0::3]), ("green", rgb[1::3]), ("blue", rgb[2::3]), ("luma", luma)):
            counts[name] = count = [0] * 64
            for v in codes: count[v // 4] += 1
        most = max(map(max, counts.values()))            # one scale for all four
        for name, count in counts.items():
            shown = r["scopes"]["histogram"][name]
            # Luma that falls on the edge of a bar may round into the next one.
            gap = max(abs(a - b) for a, b in zip(shown, scope(count, most)))
            need(gap <= (4 if name == "luma" else 0), "the %s histogram of the %s side is %d off" % (name, side, gap))
        for name, codes, cols, plane in (("waveform", luma, r["scopes"]["waveformColumns"], 0), ("parade", rgb[0::3], r["scopes"]["paradeColumns"], 0)):
            seen = base64.b64decode(r["scopes"][name]); cols = int(cols)
            hit = [0] * (64 * cols)
            for i, v in enumerate(codes): hit[v // 4 * cols + i % w * cols // w] += 1
            wrong = sum((a > 0) != (b > 0) for a, b in zip(seen, hit)) / len(hit)
            need(wrong <= .01, "%.1f%% of the %s is elsewhere" % (100 * wrong, name))
        need(any(base64.b64decode(r["scopes"]["vectorscope"])), "the vectorscope is empty")
        lv = r[side]
        need(abs(lv["mean"] - sum(luma) / len(luma)) <= 1.01 and abs(lv["low"] - min(luma)) <= 1 and abs(lv["high"] - max(luma)) <= 1, "the levels are %r" % lv)
    _, both, w, h = ask(wipe=500)
    a, b = ask(wipe=1000)[1], ask(wipe=0)[1]
    for y in range(h): need(both[y * w * 3:(y * w + w // 2) * 3] == a[y * w * 3:(y * w + w // 2) * 3] and both[(y * w + w // 2) * 3:(y + 1) * w * 3] == b[(y * w + w // 2) * 3:(y + 1) * w * 3], "the wipe joins other pictures")
    passed("an agent's split still is saved left and draft right, and its histogram, waveform, parade and levels are those of the picture")


def keyed_values(d):
    """What a preview says of a grade with keys: the values of one frame of the show, later ones a second later, and nothing for a grade without."""
    ask = lambda scene: d.agent("grades.preview", dict(layer_of(scene), **NEUTRAL)).get("keyed")
    time.sleep(.15)
    need(ask(HAND) is None, "a layer without keys has keyed values")

    def told():
        time.sleep(.15)
        k = ask(KEYED)
        need(k, "a layer with keys has no keyed values")
        return {"grade_exposure": k["exposure"], "grade_saturation": k["saturation"], "grade_temperature": k["temperature"], "grade_lut_mix": k.get("lutMix", 1000),
                "grade_gain": k["wheels"]["gain"]["master"], "grade_power_red": k["wheels"]["power"]["red"], "grade_lift_green": k["wheels"]["lift"]["green"], "grade_offset_blue": k["wheels"]["offset"]["blue"]}
    # The keys are in thousandths, in kelvin and, for the wheels, in millionths.
    fits = lambda got: [f for f in range(F0, LAST + 1) if all(abs(got[name] - value(name, f)) <= (20 if name in ("grade_gain", "grade_power_red", "grade_lift_green", "grade_offset_blue") else 1) for name in TRACKS)]
    first, last = ({name: value(name, f) for name in TRACKS} for f in (F0, LAST))
    # Before the first key a product that forgets the time says the same as a right one.
    end = time.monotonic() + 45
    while (one := told()) == first: need(time.monotonic() < end, "the keyed values never leave the first key"); time.sleep(.5)
    time.sleep(1); two = told()
    for got in (one, two): need(fits(got), "no frame of the show has the keyed values %r" % got)
    need(one == last or max(fits(two)) > min(fits(one)), "the keyed values stand still: %r" % one)
    passed("a preview tells the values that the keys give, %s, and none for a grade without keys"
           % ("those after the last key" if one == last else "those of show frame %d and then of %d" % (min(fits(one)), max(fits(two)))))


def places(more, ids):
    """Every other place that a grade can have, alone and in a row, and the library.

    The order is the product's: an input's grade, the layer's, that of the Scene input, Program's
    (docs/spec/server-client-protocol.md; pkgs/live_video/live.blood and float.blood draw it)."""
    chart, scene, program, layer = {"target": "input", "input": "3"}, {"target": "input", "input": str(HAND)}, {"target": "program"}, layer_of(HAND)
    a, b, c = MILD
    for other in ((a, c, b), (b, a, c), (b, c, a), (c, a, b), (c, b, a), (a, b), (a, c), (b, c)):
        m, x = off(in_turn(*other), in_turn(a, b, c))
        need(m > 1.5 * MEAN and x > 1.5 * MOST, "the chart cannot tell the three grades from another order, or from two of them (%.2f, %.2f)" % (m, x))
    values = lambda cdl: dict(NEUTRAL, cdl=cdl_xml(cdl))
    clip, again, plan = RUN + "/rec/places.mkv", RUN + "/rec/kept.mkv", []
    d = Daemon(P, BUNDLE, "--record-program", clip, "--record-on-start", *more)
    put = lambda place, cdl: write(d, "grades.set", dict(place, **values(cdl)))
    use = lambda place, grade: write(d, "grades.use", dict(place, grade=grade))

    def clear(*places):
        for place in places: write(d, "grades.clear", place)

    def shot(name, *row, want=None):
        mark(d, len(plan)); plan.append((name, want or in_turn(*row)))

    def library(): return {row["name"]: row for row in d.agent("grades.library", {})["grades"]}
    take(d, HAND)
    clear(layer); shot("no grade")
    put(chart, a); shot("the input's", a)
    put(layer, b); shot("the input's and the layer's", a, b)
    put(program, c); shot("the input's, the layer's and Program's", a, b, c)
    clear(chart, layer); shot("Program's alone", c)
    put(layer, b); put(scene, a); shot("the layer's, the Scene input's and Program's", b, a, c)
    clear(layer, scene, program); shot("none again")
    passed("grades of an input, a layer, a Scene input and Program are taken and taken off")

    write(d, "grades.addLibrary", dict(name="Evening", **values(a)))
    grade = library()["Evening"]["grade"]
    use(chart, grade); use(program, grade); shot("one library grade on the input and on Program", a, a)
    write(d, "grades.editLibrary", dict(grade=grade, **values(b))); shot("the same after the library's values changed", b, b)
    row = library()["Evening"]
    need(row["uses"] == 2 and row["name"] == "Evening", "the library says %r" % row)
    why = refused(d, "grades.removeLibrary", {"grade": grade})
    need(why == "grade_in_use", "a library grade in use was refused with %r" % why)
    put(chart, a); shot("values of its own on the input, the library's on Program", a, b)
    write(d, "grades.editLibrary", dict(grade=grade, **values(c))); shot("the same after the library's values changed again", a, c)
    need(library()["Evening"]["uses"] == 1, "an input with values of its own still counts as a follower")
    clear(chart); write(d, "grades.applyPreset", dict(program, preset="bw")); shot("the built-in black and white on Program", want=[black_white(p) for p in PATCHES])
    use(chart, grade); put(program, a); shot("the library's on the input, values of its own on Program", c, a)
    d.stop()

    # The same show again: what follows the library still does, and Program has its values.
    d, kept = Daemon(P, BUNDLE, "--record-program", again, "--record-on-start", *more), len(plan)
    take(d, HAND); time.sleep(1); mark(d, kept)
    rows = {(r["target"], r.get("input")): r for r in d.agent("grades.targets", {})["targets"]}
    need(rows["input", "3"].get("grade") == grade and rows["program", None]["graded"] and rows["program", None].get("grade") is None and not rows["input", str(HAND)]["graded"], "after the restart the targets are %r" % rows)
    write(d, "grades.editLibrary", dict(grade=grade, **values(b))); mark(d, kept + 1)
    # The show as it was before.
    clear(chart, program); write(d, "grades.removeLibrary", {"grade": grade})
    need(not library(), "the library still has %r" % library())
    write(d, "grades.set", dict(layer, **dict(NEUTRAL, lut=ids["three-33"])))
    d.stop()

    def shots(name, wanted):
        by, n = {}, 0
        for i, _, n in recording(name):
            if n is not None: by.setdefault(n, []).append(i)
        for n in wanted: need(len(by.get(n, [])) >= 4, "%s has no picture of sample %d" % (name, n))
        got = patches(name, [by[n][2] for n in wanted])
        return [got[by[n][2]] for n in wanted]
    say("the limit of what follows: a grade that is 1 % off in one channel, or in its saturation, passes; 3 % off in one channel does not")
    after = [want for _, want in plan[1:]] + [None]
    # Here a fault of the product looks like the next sample: Program's grade in place of the others, and an input that does
    # not follow the library. So these two are judged as they are; a recording that is too slow shows in the samples around them.
    alike = {"the input's, the layer's and Program's", "the same after the library's values changed"}
    need(alike <= {name for name, _ in plan}, "a sample has another name now: %r" % sorted(alike))
    for (name, want), later, picture in zip(plan, after, shots(clip, range(kept))):
        # The third picture of a sample is judged, and the next grade comes 0.35 s after its marker.
        need(later is None or name in alike or off(picture, want)[0] <= MEAN or off(picture, later)[0] > MEAN,
             "no verdict on the product: the picture of \"%s\" has the grade of the next sample already. Fewer than about 9 pictures a second were recorded; run this row alone" % name)
        say("%s: mean %.3f, at most %.2f from the formula" % ((name,) + judge(name, picture, want)))
    for name, want, picture in zip(("after a restart", "after a restart and another change of the library"), (in_turn(c, a), in_turn(b, a)), shots(again, (kept, kept + 1))):
        say("%s: mean %.3f, at most %.2f from the formula" % ((name,) + judge(name, picture, want)))
    passed("grades of an input, a layer, a Scene input and Program apply in that order, a library grade changes on everything that follows it and on nothing else, and all of it is there after a restart")


def restarts(more, hashes, ids):
    """The same show again: whole, with a damaged LUT, and without its file."""
    orphan = BUNDLE + "/assets/luts/" + hashlib.sha256(b"nobody").hexdigest() + ".cube"
    open(orphan, "wb").write(LUTS["one-2"][1])
    file, bare = BUNDLE + "/assets/luts/" + hashes["three-33"], [tuple(map(float, p)) for p in PATCHES]
    body = open(file, "rb").read()
    keep = sorted(h for n, h in hashes.items() if n != "one-2")
    for n, (what, make, want, told) in enumerate((
            ("whole", lambda: None, through("three-33", "tetrahedral"), False),
            ("damaged", lambda: open(file, "wb").write(body.replace(b"0.", b"1.", 1)), bare, True),
            ("gone", lambda: os.remove(file), bare, True))):
        make()
        clip = "%s/rec/again%d.mkv" % (RUN, n)
        d = Daemon(P, BUNDLE, "--record-program", clip, "--record-on-start", *more)
        take(d, HAND); time.sleep(2.5)
        left = stored()
        names = sorted(r["name"] for r in d.agent("grades.luts", {})["luts"])
        need(names == sorted(set(LUTS) - {"one-2"}), "after the restart the show has %r" % names)
        d.stop()
        need(left == (keep if what != "gone" else [k for k in keep if k != hashes["three-33"]]), "%s: assets/luts holds %r" % (what, left))
        length = int(ffmpeg_count(whole_film(clip)))
        m, x = judge("the picture with the LUT file " + what, patches(clip, [length - 15])[length - 15], want)
        line = re.findall(r"the LUT %s is left out of the picture: .*" % hashes["three-33"], open(d.log).read())
        need(bool(line) == told and len(line) <= 1, "%s: the log says %r" % (what, line))
        say("LUT file %s: mean %.3f, at most %.2f from %s%s" % (what, m, x, "the ungraded picture" if told else "FFmpeg's", "; log: " + line[0] if line else ""))
    passed("after a restart the LUTs still apply and unused files are gone; a damaged or missing one costs its look alone, and is reported")


def ffmpeg_count(clip):
    r = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0", clip], capture_output=True, text=True, check=True)
    return r.stdout.strip().strip(",")


print("VERSIONS " + subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.split("\n")[0])
if sys.argv[1:] not in ([], ["--linear"], ["--large"]): sys.exit("usage: grade_daemon.sh [--linear | --large]")
try: main("--linear" in sys.argv[1:])
finally:
    for d in P.daemons:
        if d.child.poll() is None: d.child.kill()
for said in P.said: need(not any(k in said for k in P.keys.values()), "a token is in an answer")
