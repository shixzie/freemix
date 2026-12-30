"""The run behind ten_layers.sh. The reference is drawn here, from the project's numbers and the words of
docs/spec/server-client-protocol.md ("Protocol 2.43"): crop, key, effects, then the transform. Nothing of it comes from the daemon.

Every source is a chart of flat cells, so a pixel away from the edges has one right colour, whatever filter a renderer scales with.
`--self-test` shows without a daemon that the judge sees each part of each layer that is left out or done wrongly."""
import copy, json, math, os, random, re, struct, subprocess, sys, time, zlib
from program_film import whole_film

W, H, LOW = 640, 360, 320                               # below LOW run the markers
CW, CH, COLS, ROWS = 64, 40, 10, 9                      # the cells of a chart
EDGE = 3                                                # a pixel this near to an edge is not judged: 4:2:0 colour and filters blur it
WIDE, HALF = 24, 128                                    # how far one pixel may be off; frames between two turns of a movement
MEAN, SHARE = 6.0, 0.02                                 # a region's mean may be so many codes off, and so many pixels of a layer more than WIDE
TIMES = [97, 150, 203, 262, 315, 371]                   # show frames to judge, each at another place of the movement
GREEN, BLUE, BLACK, WHITE = (16, 192, 32), (24, 48, 208), (6, 6, 6), (250, 250, 250)


# ---- the sources ------------------------------------------------------------
def luma(c): return .2126 * c[0] + .7152 * c[1] + .0722 * c[2]


def chroma(a, b):
    """The larger difference of BT.709 Cb and Cr, in codes."""
    cb = lambda c: (c[2] - luma(c)) / 1.8556
    cr = lambda c: (c[0] - luma(c)) / 1.5748
    return max(abs(cb(a) - cb(b)), abs(cr(a) - cr(b)))


def chart(seed, special, good):
    """Cells that stand out from their neighbours. `special(column, row)` is a fixed colour or None."""
    dice, out = random.Random(seed), []
    for r in range(ROWS):
        for c in range(COLS):
            one = special(c, r)
            while one is None:
                one = tuple(dice.randrange(20, 236) for _ in range(3))
                near = out[-1:] * (c > 0) + out[(r - 1) * COLS + c:][:1] * (r > 0)
                if not good(one) or any(max(abs(a - b) for a, b in zip(one, n)) < 70 for n in near): one = None
            out.append(one)
    return out


CHARTS = {
    "room": chart(1, lambda c, r: BLACK if r * CH >= LOW else None, lambda v: 40 < luma(v) < 200),
    "green": chart(2, lambda c, r: GREEN if (c + 2 * r) % 3 == 0 else None, lambda v: chroma(v, GREEN) > 95),
    "blue": chart(3, lambda c, r: BLUE if (c + r) % 3 == 0 else None, lambda v: chroma(v, BLUE) > 95),
    "dark": chart(4, lambda c, r: {0: BLACK, 2: WHITE}.get((c + 2 * r) % 4), lambda v: 80 < luma(v) < 170),
    "matte": chart(5, lambda c, r: WHITE if (c + r) % 2 else BLACK, None),
    "white": [WHITE] * (COLS * ROWS),
}
INPUTS = {name: n for n, name in enumerate(CHARTS, 2)}  # input 1 is the scene

# ---- the layers -------------------------------------------------------------
# A key: its word in the project, its numbers, and which colours it cuts. No cell of a chart lies on a ramp.
KEYS = {
    "green": ("Chroma", dict(red=16, green=192, blue=32, similarity=50, smoothness=20, spill=0), lambda v, m: chroma(v, GREEN) <= 50),
    "blue": ("Chroma", dict(red=24, green=48, blue=208, similarity=50, smoothness=20, spill=0), lambda v, m: chroma(v, BLUE) <= 50),
    "above": ("Luma", dict(low=30, high=255, softness=20, invert=False), lambda v, m: luma(v) <= 30),
    "band": ("Luma", dict(low=30, high=230, softness=15, invert=False), lambda v, m: luma(v) <= 30 or luma(v) >= 230),
    "below": ("Luma", dict(low=200, high=255, softness=15, invert=True), lambda v, m: luma(v) >= 215),
    "fill": ("Fill", dict(key_input={"value": INPUTS["matte"]}, channel="Luma", low=100, high=255, softness=30, invert=False), lambda v, m: luma(m) <= 100),
    "hole": ("Fill", dict(key_input={"value": INPUTS["matte"]}, channel="Luma", low=100, high=255, softness=30, invert=True), lambda v, m: luma(m) >= 130),
}


def layer(source, key, crop, box, effects, turns=0, tilt=0, opacity=255, **moves):
    """`moves` names what moves and how far it is after HALF frames; after twice as many it is back."""
    return dict(source=source, key=key, crop=crop, box=box, effects=effects, turns=turns, tilt=tilt, opacity=opacity, moves=moves)


BC, SAT, LEVELS, FLIP = "brightness_contrast", "saturation", "levels", "flip"
# From back to front. Each has a crop, a transform, a key and effects of its own.
LAYERS = [
    layer("green", "green", (10, 20, 220, 130), (8, 6, 190, 112), [(SAT, -70)], x=40),
    layer("blue", "blue", (200, 50, 240, 140), (140, 24, 176, 100), [(BC, 15, 30), (SAT, 50)], tilt=12000, y=24),
    layer("dark", "above", (30, 100, 200, 160), (262, 6, 160, 128), [(LEVELS, 20, 220)], opacity=160, x=-48),
    layer("green", "green", (300, 10, 200, 125), (370, 6, 176, 108), [(FLIP, 1, 0), (SAT, 40)], turns=1, y=40),
    layer("dark", "below", (330, 60, 260, 150), (420, 40, 172, 100), [(BC, -10, 20), (SAT, -40)], opacity=200, tilt=-8000, tilt_to=16000),
    layer("blue", "fill", (100, 60, 260, 150), (-24, 160, 200, 116), [(LEVELS, 0, 200), (FLIP, 0, 1)], x=32),
    layer("blue", "blue", (20, 140, 210, 130), (150, 100, 176, 120), [(BC, 20, -20)], turns=3, opacity=210, x=20),
    layer("green", "green", (380, 150, 240, 140), (246, 168, 150, 92), [(SAT, 60), (BC, -15, 10)], scale=13500),
    layer("dark", "band", (60, 10, 230, 160), (360, 160, 164, 112), [(BC, 0, 25)], turns=2, tilt=-9000, y=-20),
    layer("green", "hole", (120, 100, 250, 200), (480, 140, 156, 150), [(FLIP, 1, 1), (SAT, -30)], opacity=230, x=-56),
]


def effect(step, v):
    name, *p = step
    clamp = lambda x: min(255., max(0., x))
    if name == BC: return tuple(clamp((x - 128) * (100 + p[1]) / 100 + 128 + p[0]) for x in v)
    if name == LEVELS: return tuple(clamp((x - p[0]) * 255 / (p[1] - p[0])) for x in v)
    if name == SAT:
        y = .299 * v[0] + .587 * v[1] + .114 * v[2]
        return tuple(clamp(y + (x - y) * (100 + p[0]) / 100) for x in v)
    return v


def moved(one, name, base, frame):
    """A straight line to the other end and back again."""
    if name not in one["moves"]: return base
    at = frame % (2 * HALF)
    return base + (one["moves"][name] - (base if name in ("scale", "tilt_to") else 0)) * (at if at <= HALF else 2 * HALF - at) / HALF


# ---- the reference ----------------------------------------------------------
class Picture:
    """What every pixel above LOW must show. `ids` holds a number for each stack of cells, `rows` the same without the edges."""

    def __init__(self, layers, frame):
        self.known, self.stack, self.colour, self.top, self.under = {}, [], [], [], []
        flat = [self.id(None, 0, CHARTS["room"][c], c, 1.) for c in range(COLS * ROWS)]
        self.ids = [[flat[y // CH * COLS + x // CW] for x in range(W)] for y in range(LOW)]
        for n, one in enumerate(layers, 1): self.draw(n, one, frame)
        self.rows = self.inside()

    def id(self, below, n, colour, cell, alpha):
        key = (None if alpha == 1 else below, n, cell)
        if key not in self.known:
            self.known[key] = len(self.colour)
            self.colour.append(colour if alpha == 1 else tuple(a * alpha + b * (1 - alpha) for a, b in zip(colour, self.colour[below])))
            self.top.append(n)
            self.under.append(None if alpha == 1 else below)
        return self.known[key]

    def draw(self, n, one, frame):
        (cx, cy, cw, ch), (x, y, w, h) = one["crop"], one["box"]
        factor, turns, side = moved(one, "scale", 10000, frame) / 10000, one["turns"], one["turns"] % 2
        tilt = math.radians(moved(one, "tilt_to", one["tilt"], frame) / 1000)
        mx, my = moved(one, "x", x, frame) + (h if side else w) / 2, moved(one, "y", y, frame) + (w if side else h) / 2
        w, h = w * factor, h * factor
        fw, fh = (h, w) if side else (w, h)             # as it lies on the canvas, before the tilt
        s, c = math.sin(tilt), math.cos(tilt)
        rx, ry = (abs(c) * fw + abs(s) * fh) / 2, (abs(s) * fw + abs(c) * fh) / 2
        if my + ry > LOW - 2: raise ValueError("layer %d reaches the markers at frame %d" % (n, frame))
        cells, flips = [], [e for e in one["effects"] if e[0] == FLIP]
        for cell, v in enumerate(CHARTS[one["source"]]):
            if one["key"] and KEYS[one["key"]][2](v, CHARTS["matte"][cell]): cells.append(None); continue
            for step in one["effects"]: v = effect(step, v)
            cells.append(v)
        left_right, up_down = any(e[1] for e in flips), any(e[2] for e in flips)
        alpha, seen = one["opacity"] / 255, {}
        for py in range(max(0, int(my - ry)), min(LOW, int(my + ry) + 2)):
            row, dy = self.ids[py], py + .5 - my
            for px in range(max(0, int(mx - rx)), min(W, int(mx + rx) + 2)):
                dx = px + .5 - mx
                u, v = c * dx + s * dy + fw / 2, c * dy - s * dx + fh / 2
                if not (0 <= u < fw and 0 <= v < fh): continue
                # Back from a clockwise quarter turn.
                if turns == 1: u, v = v, h - u
                elif turns == 2: u, v = w - u, h - v
                elif turns == 3: u, v = w - v, u
                if left_right: u = w - u
                if up_down: v = h - v
                cell = int(cy + v * ch / h) // CH * COLS + int(cx + u * cw / w) // CW
                if cells[cell] is None: continue
                key = (row[px], cell)
                if key not in seen: seen[key] = self.id(row[px], n, cells[cell], cell, alpha)
                row[px] = seen[key]

    def inside(self):
        level = []
        for row in self.ids:
            out, x = [-1] * W, 0
            while x < W:
                end = x
                while end < W and row[end] == row[x]: end += 1
                a, b = x + EDGE if x else 0, end - EDGE if end < W else W
                if b > a: out[a:b] = [row[x]] * (b - a)
                x = end
            level.append(out)
        none = [-1] * W
        return [none if y < EDGE or y >= LOW - EDGE else [v[0] if v.count(v[0]) == len(v) else -1 for v in zip(*level[y - EDGE:y + EDGE + 1])] for y in range(LOW)]

    def seen(self):
        """{layer: (judged pixels on top, those of them that let another layer through)}"""
        out = {n: [0, 0] for n in range(len(LAYERS) + 1)}
        for row in self.rows:
            for i in row:
                if i < 0: continue
                out[self.top[i]][0] += 1
                if self.under[i] is not None and self.top[self.under[i]]: out[self.top[i]][1] += 1
        return out

    def rgb(self, dice=None):
        """These pixels as a file would hold them. With dice, as badly as an encoder may."""
        out = bytearray()
        for row in self.ids:
            line = [self.colour[i] for i in row]
            if dice: line = [tuple((a + 2 * b + c) / 4 + dice.choice((-3, -1, 0, 1, 3)) for a, b, c in zip(line[max(0, x - 1)], line[x], line[min(W - 1, x + 1)])) for x in range(W)]
            for v in line: out += bytes(min(255, max(0, round(c))) for c in v)
        return bytes(out)


def judge(rgb, want):
    """What is wrong with a recorded picture: (layer, words). Layer 0 is the background."""
    count, total, wide = {}, {}, {}
    for y, row in enumerate(want.rows):
        at = y * W * 3
        for x, i in enumerate(row):
            if i < 0: continue
            r, g, b = rgb[at + 3 * x], rgb[at + 3 * x + 1], rgb[at + 3 * x + 2]
            c = want.colour[i]
            count[i] = count.get(i, 0) + 1
            t = total.setdefault(i, [0, 0, 0])
            t[0] += r; t[1] += g; t[2] += b
            if abs(r - c[0]) > WIDE or abs(g - c[1]) > WIDE or abs(b - c[2]) > WIDE: wide[i] = wide.get(i, 0) + 1
    faults, worst, most = [], 0, 0
    for n in range(len(LAYERS) + 1):
        mine = [i for i in count if want.top[i] == n]
        pixels = sum(count[i] for i in mine)
        share = sum(wide.get(i, 0) for i in mine) / max(1, pixels)
        most = max(most, share)
        if share > SHARE: faults.append((n, "%.1f%% of %d pixels are more than %d codes off" % (100 * share, pixels, WIDE)))
        for i in mine:
            if count[i] < 60: continue
            got = [t / count[i] for t in total[i]]
            off = max(abs(a - b) for a, b in zip(got, want.colour[i]))
            worst = max(worst, off)
            if off > MEAN: faults.append((n, "%d pixels are (%.0f, %.0f, %.0f) and not (%.0f, %.0f, %.0f)" % (count[i], *got, *want.colour[i])))
    return faults, worst, most


def enough(want, frame):
    """Each layer has something to judge, and what lets others through has some on top of another layer."""
    seen = want.seen()
    for n, one in enumerate(LAYERS, 1):
        if seen[n][0] < 600 or one["opacity"] < 255 and seen[n][1] < 150: return "layer %d shows %d pixels, %d over another, at frame %d" % (n, *seen[n], frame)
    return ""


def self_test():
    sys.stdout.reconfigure(line_buffering=True)
    dice, pictures = random.Random(7), {f: Picture(LAYERS, f) for f in TIMES}
    for f, want in pictures.items():
        why = enough(want, f) or judge(want.rgb(dice), want)[0]
        if why: sys.exit("FAIL frame %d: %s" % (f, why))
        print("frame %d: judged pixels of the layers %s" % (f, [row[0] for row in want.seen().values()]))
    for f in range(0, 2 * HALF, 16):
        for n, one in enumerate(LAYERS, 1): Picture([], 0).draw(n, one, f)      # refuses a layer that reaches the markers
    frame, tried, blind = TIMES[1], 0, []
    want = pictures[frame]

    def wrong(what, layers, at=frame):
        nonlocal tried
        tried += 1
        if not judge(Picture(layers, at).rgb(dice), want)[0]: blind.append(what)
    for n, one in enumerate(LAYERS):
        def other(what, **change): wrong("layer %d, %s" % (n + 1, what), LAYERS[:n] + [dict(one, **change)] + LAYERS[n + 1:])
        (cx, cy, cw, ch), (x, y, w, h) = one["crop"], one["box"]
        wrong("layer %d left out" % (n + 1), LAYERS[:n] + LAYERS[n + 1:])
        other("no key", key=None)
        other("no crop", crop=(0, 0, W, H))
        other("the crop 12 pixels aside", crop=(cx - 10, cy + 12, cw, ch))
        other("no effect", effects=[])
        for k, step in enumerate(one["effects"]): other("without " + step[0], effects=one["effects"][:k] + one["effects"][k + 1:])
        other("half a turn more", turns=(one["turns"] + 2) % 4)
        other("6 pixels aside", box=(x + 6, y, w, h))
        other("a tenth smaller", box=(x, y, w * .9, h * .9))
        if one["tilt"]: other("tilted the other way", tilt=-one["tilt"], moves=dict(one["moves"], **({"tilt_to": -16000} if "tilt_to" in one["moves"] else {})))
        if one["opacity"] < 255: other("opaque", opacity=255)
        other("standing still", moves={})
    # Only neighbours that lie over each other can show their order.
    over = [(a, b) for a in range(len(LAYERS)) for b in range(a + 1, len(LAYERS)) if judge(Picture(swapped(a, b), frame).rgb(), want)[0]]
    tried += len(over)
    if len(over) < 9: blind.append("the order of the layers: only %r" % over)
    wrong("eight frames late", LAYERS, frame + 8)
    if blind: sys.exit("FAIL the judge does not see: " + "; ".join(blind))
    print("PASS self-test: %d right pictures, %d wrong ones, all told apart; %d pairs show their order" % (len(TIMES), tried, len(over)))


def swapped(a, b):
    out = list(LAYERS)
    out[a], out[b] = out[b], out[a]
    return out


# ---- the show ---------------------------------------------------------------
def png(path, w, h, rgb):
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + rgb[y * w * 3:(y + 1) * w * 3] for y in range(h))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))


REFINE = {"clip_black": 0, "clip_white": 255, "choke": 0, "edge_softness": 0, "despill": "Off", "light_wrap": 0, "light_wrap_width": 0}


def saved(n, source, z, box, turns=0, tilt=0, **more):
    x, y, w, h = box
    return dict({"id": {"value": n}, "name": "Layer %d" % n, "source": {"Input": {"id": {"value": INPUTS[source]}}}, "enabled": True, "opacity": 255, "z_order": z,
                 "geometry": {"translation_x": x, "translation_y": y, "width": w, "height": h, "rotation": "Deg%d" % (90 * turns), "tilt_millidegrees": tilt, "anchor": {"x": 5000, "y": 5000}}}, **more)


def scene():
    """The background, the ten layers in an order that is not theirs, and two markers that tell the frame of the show."""
    rows, tracks = [saved(30, "room", 0, (0, 0, W, H))], []
    for n, one in enumerate(LAYERS, 1):
        kind, numbers, _ = KEYS[one["key"]]
        rows.append(saved(n, one["source"], 10 * n, one["box"], one["turns"], one["tilt"], opacity=one["opacity"], crop=dict(zip(("x", "y", "width", "height"), one["crop"])),
                          key={kind: {"0": dict(numbers, refinement=REFINE)}}, effects=[{"name": e[0], "parameters": list(e[1:])} for e in one["effects"]]))
        for name in one["moves"]:
            base = {"x": one["box"][0], "y": one["box"][1], "scale": 10000, "tilt_to": one["tilt"]}[name]
            tracks.append({"layer": {"value": n}, "property": "tilt" if name == "tilt_to" else name,
                           "keyframes": [{"frame": HALF * k, "value": round(moved(one, name, base, HALF * k))} for k in range(120)]})
    random.Random(10).shuffle(rows)
    rows += [saved(31, "white", 1000, (0, LOW + 2, 10, 10)), saved(32, "white", 1001, (0, LOW + 14, 10, 10))]
    # As in grade_daemon.py: one marker is a pixel further on every frame, the other every 513 frames.
    tracks.append({"layer": {"value": 31}, "property": "x", "keyframes": [{"frame": 513 * n + a, "value": a} for n in range(30) for a in (0, 512)]})
    tracks.append({"layer": {"value": 32}, "property": "x", "keyframes": [{"frame": 513 * n + a, "value": 20 * n} for n in range(30) for a in (0, 512)]})
    return {"id": {"value": 1}, "name": "Ten layers", "background": {"red": 0, "green": 0, "blue": 0, "alpha": 255}, "layers": rows, "animation": {"tracks": tracks}}


def new_show(program, bundle):
    subprocess.run([program, "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    for name, cells in CHARTS.items():
        lines = [b"".join(bytes(v) * CW for v in cells[r * COLS:(r + 1) * COLS]) * CH for r in range(ROWS)]
        png("%s/assets/%s.png" % (bundle, name), W, H, b"".join(lines))
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": 30, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    kinds = {1: ("Scene", {"Scene": {"scene_id": {"value": 1}}}), **{n: (name, {"Image": {"config": {"asset_uri": "asset://%s.png" % name}}}) for name, n in INPUTS.items()}}
    p["inputs"] = [dict(copy.deepcopy(row), id={"value": n}, name=name, kind=kind) for n, (name, kind) in kinds.items()]
    p["input_audio_strips"] = [dict(copy.deepcopy(strip), input={"value": n}) for n in kinds]
    p["scenes"] = [scene()]
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    for output in p["outputs"]: output["video_source"] = output["audio_source"] = {"value": 1}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)


# ---- the recording ----------------------------------------------------------
def ffmpeg(*words):
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", *words], capture_output=True)
    if r.returncode: raise RuntimeError("ffmpeg %s: %s" % (" ".join(words)[:200], r.stderr.decode()[-500:]))
    return r.stdout


def clock(path):
    """{show frame: the first picture of the file that shows it}, from the markers."""
    # Grey first: a 4:2:0 picture can only be cut at even lines.
    strip = lambda y: ffmpeg("-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "format=gray,crop=%d:1:0:%d" % (W, y), "-f", "rawvideo", "-")
    fine, coarse, out = strip(LOW + 7), strip(LOW + 19), {}

    def at(data, i):
        lit = [x for x, v in enumerate(data[i * W:(i + 1) * W]) if v > 190]
        return (lit[0] + lit[-1] - 9) / 2 if lit and lit[-1] - lit[0] < 14 else None
    for i in range(len(fine) // W):
        a, b = at(fine, i), at(coarse, i)
        if a is not None and b is not None: out.setdefault(round(a) + 513 * round(b / 20), i)
    return out


def quantizer(text):
    """What trace_headers says of the slices of an H.264 file: how coarsely each was coded, sorted. 0 is without loss, 51 the coarsest."""
    start, out = 26, []
    for name, value in re.findall(r"\b(pic_init_qp_minus26|slice_qp_delta)\s+[01]+\s*=\s*(-?\d+)", text):
        if name == "slice_qp_delta": out.append(start + int(value))
        else: start = 26 + int(value)
    return sorted(out)


def coarseness(path):
    """For the reader of a red run: from about 28 on, the encoder alone may be further off than MEAN. It decides nothing."""
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "info", "-i", path, "-map", "0:v:0", "-c", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"], capture_output=True)
    found = quantizer(r.stderr.decode(errors="replace"))
    return "QP %d to %d, in the middle %d (%d slices)" % (found[0], found[-1], found[len(found) // 2], len(found)) if found else "QP unknown: FFmpeg named none"


def picture(path, i):
    raw = ffmpeg("-i", path, "-map", "0:v:0", "-vf", "select='eq(n\\,%d)',crop=%d:%d:0:0,scale=in_color_matrix=bt709:in_range=limited:flags=accurate_rnd+full_chroma_int+full_chroma_inp,format=rgb24" % (i, W, LOW),
                 "-fps_mode", "passthrough", "-f", "rawvideo", "-")
    if len(raw) != W * LOW * 3: raise RuntimeError("picture %d of the recording could not be read: %d bytes" % (i, len(raw)))
    return raw


def main():
    from data_daemon import BIN, Daemon, Run
    work = os.environ["FM_WORK"]
    run, failed = Run(work + "/layers"), []
    os.makedirs(run.RUN + "/home")
    new_show(BIN + "/freemix-cli", run.RUN + "/show.freemix")
    try:
        d = Daemon(run, run.RUN + "/show.freemix", "--record-program", run.RUN + "/program.mkv", "--record-on-start")
        # The frame of the show is not asked for: the markers in the file tell it. A busy computer starts later and leaves frames out.
        time.sleep(TIMES[-1] / 30 + 6)
        d.stop()
    finally:
        run.close()
    film = whole_film(run.RUN + "/program.mkv")
    seen = clock(film)
    if not seen: sys.exit("FAIL no picture of the recording has both markers")
    print("the recording shows %d frames of the show, %d to %d" % (len(seen), min(seen), max(seen)), flush=True)
    print("the encoder of the recording: " + coarseness(film), flush=True)
    frames = [min(seen, key=lambda f: abs(f - t)) for t in TIMES]
    if any(abs(f - t) > 20 for f, t in zip(frames, TIMES)): sys.exit("FAIL no picture near the show frames %r: the nearest are %r" % (TIMES, frames))
    pictures = {}
    for f in frames:
        want, got = Picture(LAYERS, f), picture(film, seen[f])
        pictures[f] = want, got
        thin = enough(want, f)
        if thin: sys.exit("FAIL nothing can be judged: " + thin)
        faults, worst, most = judge(got, want)
        print("%s show frame %d: a region is at most %.1f codes off, and at most %.2f%% of a layer's pixels more than %d" % ("FAIL" if faults else "PASS", f, worst, 100 * most, WIDE), flush=True)
        for n, why in faults[:12]: print("  %s: %s" % ("layer %d" % n if n else "background", why), flush=True)
        if faults:
            failed.append(f)
            png("%s/got-%d.png" % (run.RUN, f), W, LOW, got)
            png("%s/want-%d.png" % (run.RUN, f), W, LOW, want.rgb())
            print("  see got-%d.png and want-%d.png in %s" % (f, f, run.RUN), flush=True)
    # The layers move: the picture of one time must not pass for another's. These two are far apart, near both ends of the
    # movement; the first and the second of TIMES are almost the same place, one going out and one coming back.
    if not judge(pictures[frames[1]][1], pictures[frames[3]][0])[0]:
        failed.append("blind"); print("FAIL the comparison is blind: frame %d passes for frame %d" % (frames[1], frames[3]))
    if failed: sys.exit("FAIL ten_layers: %r" % failed)
    print("PASS a recorded background and ten moving layers, each cropped, turned or scaled, keyed and with effects, are the reference at %d times" % len(frames))


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]: self_test()
    elif sys.argv[1:]: sys.exit("usage: ten_layers.sh [--self-test]")
    else: main()
