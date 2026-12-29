"""Every picture of a recorded scene whose layers follow saved curves, against the same scene set by hand.

A part is one scene, small enough to be drawn at 1920x1080 too (32 visits a picture, live.blood). Each of its layers has one parameter on a curve, and all curves take the same six values in turn, for 17 ms
each. Six more scenes hold what an operator would have typed for those six values: the script computes them from the saved
amount and the parameter's range. One recording has them all, without loss, so a picture is right only if it is the very
picture of the value that belongs to its frame. The frame's number alone says which value that is.
"""
import copy
from fractions import Fraction
import json
import math
import os
from pathlib import Path
import subprocess
import sys
import time

from data_daemon import BIN, Daemon, Run, need, read, recorder

ROOT = Path(os.environ["FM_WORK"]).resolve()
W, H = (int(n) for n in os.environ.get("MOTION_SIZE", "640x360").split("x"))
ONE = 1_000_000
VALUES = [n * ONE // 5 for n in (0, 3, 1, 4, 2, 5)]     # neighbours always differ
HOLD_MS = 17                                            # of 16.68 or 33.37 ms, so a picture that is one late has another value
MOVING, INPUT, PATTERN, WHITE = 60, 200, 52, 53
CELL_W, CELL_H, COLUMNS, LAYER_W, LAYER_H = 80, 72, 8, 64, 36
SECONDS = 5
STEPS = {"Steps": {"values": VALUES, "each": {"Free": {"millis": HOLD_MS}}, "glide": 0}}


# ---- what the saved numbers mean ----------------------------------------------------------------------------------------------
def cut_div(a, b):
    """Whole numbers, the rest left out."""
    return abs(a) // b * (1 if a >= 0 else -1)


def worth(amount, value, span):
    """What a curve at `value` adds to a parameter whose range is `span` wide."""
    return (2 * cut_div(amount * value, ONE) * span + ONE) // (2 * ONE)


def share(part, span):
    """The amount that is worth `part` of a range of `span`."""
    return round(part * ONE / span)


def nanos(frame, rate):
    return math.floor(Fraction(frame * 10**9) / rate)


def step_of(frame, rate):
    return nanos(frame, rate) // (HOLD_MS * 10**6) % len(VALUES)


# ---- the targets --------------------------------------------------------------------------------------------------------------
def at(*path):
    """Sets a number of a layer by hand, by its place in the saved layer."""
    def setter(layer, change, low=None, high=None):
        for name in path[:-1]:
            layer = layer[name]
        value = layer[path[-1]] + change
        layer[path[-1]] = value if low is None else min(max(value, low), high)
    return setter


def scaled(layer, change, *_):
    """There is no saved scale: by hand it is a smaller box around the same middle."""
    g = layer["geometry"]
    width, height = ((2 * g[k] * (10_000 + change) + 10_000) // 20_000 for k in ("width", "height"))
    g.update(translation_x=(2 * g["translation_x"] + g["width"] - width) // 2, translation_y=(2 * g["translation_y"] + g["height"] - height) // 2,
             width=width, height=height)


GEOMETRY, TILTED = ("geometry",), dict(geometry=dict(tilt_millidegrees=20_000))
MASK = dict(mask=dict(x=8, y=6, width=40, height=24, invert=False))
SQUARE = [dict(x=100, y=100), dict(x=900, y=100), dict(x=900, y=900), dict(x=100, y=900)]
MATTE = dict(matte=dict(points=SQUARE, invert=False, feather=0))


def place_targets():
    """target, setter, width of its range, how much of it, limits, what the layer has besides."""
    g = lambda name: at("geometry", name)
    m = lambda name: at("mask", name)
    c = lambda name: at("crop", name)
    return [
        ("opacity", at("opacity"), 255, -200, (0, 255), {}),
        ("x", g("translation_x"), W, -8, None, {}),
        ("y", g("translation_y"), H, 15, None, {}),
        ("width", g("width"), W, -30, None, {}),
        ("height", g("height"), H, -20, None, {}),
        ("scale", scaled, 10_000, -4_000, None, {}),
        ("rotation", g("tilt_millidegrees"), 360_000, 30_000, None, {}),
        ("tilt", g("tilt_millidegrees"), 45_000, 27_000, None, {}),
        ("anchor_x", at("geometry", "anchor", "x"), 10_000, 3_000, (0, 10_000), TILTED),
        ("anchor_y", at("geometry", "anchor", "y"), 10_000, 3_000, (0, 10_000), TILTED),
        ("z_order", at("z_order"), 2**32 - 1, 12_000, None, {}),
        ("crop_x", c("x"), W, 25, (0, W), {}),
        ("crop_y", c("y"), H, 20, (0, H), {}),
        ("crop_width", c("width"), W, -30, None, {}),
        ("crop_height", c("height"), H, -20, None, {}),
        # A mask counts in the picture that its crop leaves.
        ("mask_x", m("x"), LAYER_W, 15, None, MASK),
        ("mask_y", m("y"), LAYER_H, 5, None, MASK),
        ("mask_width", m("width"), LAYER_W, -25, None, MASK),
        ("mask_height", m("height"), LAYER_H, -15, None, MASK),
        ("matte.0.x", at("matte", "points", 0, "x"), 1_000, 400, (0, 1_000), MATTE),
        ("matte.2.y", at("matte", "points", 2, "y"), 1_000, -500, (0, 1_000), MATTE),
        ("matte_feather", at("matte", "feather"), 64, 10, (0, 64), MATTE),
    ]


def key_targets():
    refine = dict(clip_black=0, clip_white=255, choke=0, edge_softness=0, despill=dict(Green=dict(strength=0)), light_wrap=0, light_wrap_width=0)
    chroma = dict(key=dict(Chroma={"0": dict(red=20, green=200, blue=60, similarity=60, smoothness=40, spill=0, refinement=refine)}))
    luma = dict(key=dict(Luma={"0": dict(low=60, high=230, softness=40, invert=False, refinement=refine)}))
    wrapped = copy.deepcopy(luma)
    wrapped["key"]["Luma"]["0"]["refinement"].update(light_wrap=60, light_wrap_width=1)
    k = lambda kind, *path: at("key", kind, "0", *path)
    byte = (0, 255)
    rows = [("key_" + name, k("Chroma", name), 255, much, byte, chroma)
            for name, much in (("red", 120), ("green", -120), ("blue", 120), ("similarity", 100), ("smoothness", 120), ("spill", 200))]
    rows += [("key_" + name, k("Luma", name), 255, much, byte, luma) for name, much in (("low", 80), ("high", -80), ("softness", 120))]
    rows += [("key_" + name, k("Luma", "refinement", name), span, much, limits, base) for name, span, much, limits, base in (
        ("clip_black", 255, 120, byte, luma), ("clip_white", 255, -120, byte, luma), ("choke", 16, 8, (-8, 8), luma), ("edge_softness", 8, 8, (0, 8), luma),
        ("light_wrap", 255, 180, byte, wrapped), ("light_wrap_width", 8, 7, (0, 8), wrapped))]
    rows.append(("key_despill", k("Luma", "refinement", "despill", "Green", "strength"), 255, 250, byte, luma))
    return rows


def effect_targets():
    byte, rows = (0, 255), []
    for name, base, number, span, much, limits in (
            ("levels", [20, 235], 0, 255, 90, byte), ("levels", [20, 235], 1, 255, -90, byte), ("brightness_contrast", [0, 0], 0, 200, 50, (-100, 100)),
            ("brightness_contrast", [0, 0], 1, 200, 50, (-100, 100)), ("saturation", [0], 0, 200, -100, (-100, 100)), ("sharpen", [0], 0, 1_000, 1_000, (0, 1_000)),
            ("flip", [0, 0], 0, 1, 1, (0, 1)), ("flip", [0, 0], 1, 1, 1, (0, 1)), ("deinterlace", [0], 0, 3, 3, (0, 3)), ("blur", [0], 0, 16, 8, (0, 16))):
        rows.append(("effect.0.%s.%d" % (name, number), at("effects", 0, "parameters", number), span, much, limits, dict(effects=[dict(name=name, parameters=base)])))
    return rows


def curve_at(group, name, point):
    def setter(grade, change, low, high):
        points = [[int(n) for n in p.split(",")] for p in grade["depth"][group][name].split(" ")]
        points[point][1] = min(max(points[point][1] + change, low), high)
        grade["depth"][group][name] = " ".join("%d,%d" % tuple(p) for p in points)
    return setter


def grade_targets(tones=False):
    """The numbers and the wheels, or the LUT and the points of the curves."""
    flat = lambda n: dict(master=n, red=n, green=n, blue=n)
    plain = dict(exposure_millistops=0, contrast_milli=1_000, saturation_milli=1_000, temperature_kelvin=6_500, tint_milli=0)
    wheels = dict(lift=flat(0), power=flat(ONE), gain=flat(ONE), offset=flat(0), saturation=ONE)
    # Without this first touch the wheels are neutral, and a saved grade leaves them out.
    wheels["offset"]["master"] = 1_000
    turned = dict(plain, depth=dict(wheels=wheels))
    rows = [("grade_" + short, at(name), high - low, much, (low, high), plain) for short, name, low, high, much in (
        ("exposure", "exposure_millistops", -10_000, 10_000, 2_000), ("contrast", "contrast_milli", 0, 4_000, 900), ("saturation", "saturation_milli", 0, 4_000, -900),
        ("temperature", "temperature_kelvin", 2_000, 12_000, -3_500), ("tint", "tint_milli", -1_000, 1_000, 800))]
    for wheel, low, high, much in (("lift", -ONE, ONE, 300_000), ("power", 100_000, 10 * ONE, ONE), ("gain", 0, 16 * ONE, -500_000), ("offset", -4 * ONE, 4 * ONE, 250_000)):
        for part in ("master", "red", "green", "blue"):
            rows.append(("grade_" + wheel + ("" if part == "master" else "_" + part), at("depth", "wheels", wheel, part), high - low, much, (low, high), turned))
    rows.append(("grade_wheel_saturation", at("depth", "wheels", "saturation"), 4 * ONE, -900_000, (0, 4 * ONE), turned))
    if not tones:
        return rows
    rows = []
    rows.append(("grade_lut_mix", at("depth", "lut", "mix"), 1_000, 800, (0, 1_000), dict(plain, depth=dict(lut=dict(lut=1, mix=200)))))
    for color in ("master", "red", "green", "blue"):
        rows.append(("grade_curve_%s_2" % color, curve_at("curves", color, 1), 10_000, 2_500, (0, 10_000), dict(plain, depth=dict(curves={color: "0,0 5000,4000 10000,10000"}))))
    for name, most, much in (("hue_hue", 1_800, 700), ("hue_saturation", 1_000, -900), ("luma_saturation", 1_000, -900)):
        rows.append(("grade_%s_1" % name, curve_at("hues", name, 0), 2 * most, much, (-most, most), dict(plain, depth=dict(hues={name: "300,100 2100,0"}))))
    return rows


# ---- kinds of curves, on the opacity of a white layer over black --------------------------------------------------------------
def turning(name, hold, phase=0):
    return {"Wave": {"shape": name, "cycle": {"Free": {"millis": hold}}, "phase": phase}}


CURVES = [
    ("sine", dict(source=turning("Sine", 700, 250_000))), ("triangle", dict(source=turning("Triangle", 910))), ("rise", dict(source=turning("Rise", 530))),
    ("fall", dict(source=turning("Fall", 530))), ("square", dict(source=turning({"Square": {"duty": 300_000}}, 410))),
    ("random", dict(source=turning({"Random": {"seed": 7}}, 90))),
    ("envelope", dict(source={"Envelope": {"cycle": {"Free": {"millis": 870}}, "attack": 200_000, "hold": 300_000, "release": 400_000}})),
    ("glide", dict(source={"Steps": {"values": [0, 900_000, 300_000], "each": {"Free": {"millis": 330}}, "glide": 600_000}})),
    ("slow", dict(source=turning("Rise", 530), curve="Slow")), ("fast", dict(source=turning("Rise", 530), curve="Fast")),
    ("inverted", dict(source=turning("Rise", 530), curve="Inverted")), ("range", dict(source=turning("Rise", 530), low=250_000, high=750_000)),
    ("turned round", dict(source=turning("Rise", 530), amount=-800_000, offset=900_000)),
    ("smooth", dict(source=turning({"Square": {"duty": 500_000}}, 610), rise_ms=60, fall_ms=120)),
    ("beat", dict(source={"Wave": {"shape": "Rise", "cycle": {"Beats": {"length": ONE}}, "phase": 0}})),
]
BPM = 120


def chance(seed, number):
    x = (seed % 1_000_003 + 1) * 48_271 + number % 2_147_483_647
    for _ in range(4):
        x = x % 2_147_483_647 * 48_271 % 2_147_483_647
    return x % 1_000_001


def reading(source, time_ns, beat):
    """0 to a million. `beat` is the beat's position in millionths, as a fraction."""
    (kind, s), = source.items()
    (unit, cycle), = (s["each"] if kind == "Steps" else s["cycle"]).items()
    where = Fraction(time_ns, cycle["millis"] * 10**6) if unit == "Free" else beat / cycle["length"]
    where += Fraction(s.get("phase", 0), ONE)
    number = math.floor(where)
    now = math.floor((where - number) * ONE)
    if kind == "Steps":
        values, glide = s["values"], s["glide"]
        here, following = values[number % len(values)], values[(number + 1) % len(values)]
        gone = now - (ONE - glide)
        return here if gone <= 0 else here + (following - here) * gone / glide
    if kind == "Envelope":
        a, b, c = s["attack"], s["attack"] + s["hold"], s["attack"] + s["hold"] + s["release"]
        return now * ONE / a if now < a else ONE if now < b else ONE - (now - b) * ONE / s["release"] if now < c else 0
    shape = s["shape"]
    if isinstance(shape, dict):
        return chance(shape["Random"]["seed"], number) if "Random" in shape else ONE * (now < shape["Square"]["duty"])
    return {"Sine": ONE * (1 - math.cos(math.tau * now / ONE)) / 2, "Triangle": 2 * min(now, ONE - now), "Rise": now, "Fall": ONE - now}[shape]


def expected_grey(row, frames, rate, zero):
    """The code of the white layer in each of `frames`, which follow each other."""
    out, held, before = [], 0.0, None
    for frame in frames:
        now = nanos(frame, rate)
        want = reading(row["source"], now, Fraction(frame - zero) / (rate * 60 / BPM) * ONE)
        want = {"Slow": want * want / ONE, "Fast": ONE - (ONE - want) ** 2 / ONE, "Inverted": ONE - want}.get(row.get("curve"), want)
        slow = row.get("rise_ms", 0) if want > held else row.get("fall_ms", 0)
        gone = 0 if before is None else (now - before) / 10**6
        held, before = held + (want - held) * gone / (slow + gone) if slow else want, now
        low, high = row.get("low", 0), row.get("high", ONE)
        added = row.get("offset", 0) + row.get("amount", ONE) * (low + (high - low) * held / ONE) / ONE
        out.append(min(max(added * 255 / ONE, 0), 255))
    return out


# ---- the show -----------------------------------------------------------------------------------------------------------------
def cell(number):
    return number % COLUMNS * CELL_W, number // COLUMNS * CELL_H


def pattern(path):
    """Every tile of the size of a layer has all of red and green, and detail from pixel to pixel and from line to line."""
    raw = bytearray()
    for y in range(H):
        for x in range(W):
            raw += bytes((x % LAYER_W * 4, y % LAYER_H * 7, 60 + 100 * (y % 2) + 60 * (x // 2 % 2)))
    plain = path.with_suffix(".ppm")
    plain.write_bytes(b"P6 %d %d 255\n" % (W, H) + raw)
    read("ffmpeg", "-nostdin", "-v", "error", "-y", "-i", plain, "-frames:v", "1", path)
    plain.unlink()


def base_layer(number, more):
    x, y = cell(number)
    layer = dict(id=dict(value=number + 1), name="Cell %d" % number, source=dict(Input=dict(id=dict(value=PATTERN))), enabled=True, opacity=255, z_order=number,
                 geometry=dict(translation_x=x + 8, translation_y=y + 18, width=LAYER_W, height=LAYER_H, rotation="Deg0", tilt_millidegrees=0, anchor=dict(x=5_000, y=5_000)),
                 crop=dict(x=LAYER_W, y=LAYER_H, width=LAYER_W, height=LAYER_H))
    more = copy.deepcopy(more)
    layer["geometry"].update(more.pop("geometry", {}))
    layer.update(more)
    return layer


def route(target, span, much, **more):
    return dict(routes=[dict(dict(source=STEPS, target=target, amount=share(much, span)), **more)])


def by_hand(row, value):
    """What the operator would have saved: the base with this one number at its place."""
    target, setter, span, much, limits, base = row
    own = copy.deepcopy(base)
    setter(own, worth(share(much, span), value, span), *(limits or ()))
    return own


def scenes(part, targets):
    """The scene that moves, then one for each value. Also the grades of their layers."""
    out, grades = [], []
    background = dict(red=0, green=0, blue=0, alpha=255) if part != "keys" else dict(red=40, green=90, blue=160, alpha=255)
    for n, value in enumerate([None] + (VALUES if targets else [])):
        layers = []
        for i, row in enumerate(targets):
            target, setter, span, much, limits, base = row
            if part in ("grade", "tones"):
                layer = base_layer(i, {})
                own = base if value is None else by_hand(row, value)
                grades.append(dict(target=dict(scene=dict(value=MOVING + n), layer=layer["id"]), source=dict(Inline=dict(values=own))))
            else:
                layer = base_layer(i, base)
                if value is not None:
                    setter(layer, worth(share(much, span), value, span), *(limits or ()))
            if value is None:
                layer["modulation"] = route(target, span, much)
            layers.append(layer)
        if part == "place":
            # The layer whose place in the stack moves has another one beside it, which it passes.
            i = [row[0] for row in targets].index("z_order")
            mate = base_layer(i, {})
            mate.update(id=dict(value=100), name="Beside", source=dict(Input=dict(id=dict(value=WHITE))), z_order=i + 5_000)
            mate["geometry"].update(translation_x=mate["geometry"]["translation_x"] + 20, width=30)
            layers.append(mate)
        if part == "curves":
            for j, (name, curve) in enumerate(CURVES):
                layer = base_layer(j, dict(opacity=0, source=dict(Input=dict(id=dict(value=WHITE)))))
                layer["modulation"] = dict(routes=[dict(curve, target="opacity")])
                layers.append(layer)
        out.append(dict(id=dict(value=MOVING + n), name="Moving" if value is None else "By hand %d" % value, layers=layers, background=background))
    return out, grades


def new_show(path, rate, more_inputs=()):
    read(BIN + "/freemix-cli", "new", path)
    (path / "assets" / "luts").mkdir(parents=True, exist_ok=True)
    pattern(path / "assets" / "pattern.png")
    read("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color=c=white:s={W}x{H}", "-frames:v", "1", path / "assets" / "white.png")
    whole = json.loads((path / "project.json").read_text())
    p = whole["project"]
    fps = dict(num=rate.numerator, den=rate.denominator)
    p["settings"]["frame_rate"] = fps
    p["settings"]["video"].update(dims=dict(width=W, height=H), rate=fps)
    p["automix"].update(enabled=False)
    one, strip = p["inputs"][0], p["input_audio_strips"][0]
    pictures = [(PATTERN, dict(Image=dict(config=dict(asset_uri="asset://pattern.png")))), (WHITE, dict(Image=dict(config=dict(asset_uri="asset://white.png"))))]
    for n, kind in pictures + list(more_inputs):
        p["inputs"].append(dict(copy.deepcopy(one), id=dict(value=n), name="Test %d" % n, kind=kind))
        p["input_audio_strips"].append(dict(copy.deepcopy(strip), input=dict(value=n)))
    return whole


def shown(scene):
    return dict(Scene=dict(scene_id=dict(value=scene), audio_source=None))


PARTS = dict(place=place_targets, curves=list, keys=key_targets, effects=effect_targets, grade=grade_targets, tones=lambda: grade_targets(True))


def fixture(part, rate):
    targets = PARTS[part]()
    path = ROOT / part / "motion.freemix"
    path.parent.mkdir()
    made, grades = scenes(part, targets)
    whole = new_show(path, rate, [(INPUT + n, shown(MOVING + n)) for n in range(len(made))])
    p = whole["project"]
    p["main_mix"].update(desired_program=dict(value=INPUT), desired_preview=dict(value=1))
    p["scenes"].extend(made)
    if grades:
        # Two points a side: every color goes over to its neighbour.
        corners = [(b, r, g) for b in (0, 1) for g in (0, 1) for r in (0, 1)]
        (path / "assets" / "luts" / "1.cube").write_text("LUT_3D_SIZE 2\n" + "".join("%d.0 %d.0 %d.0\n" % c for c in corners))
        p["grading"]["luts"] = [dict(id=1, name="Turned", kind="ThreeD", size=2)]
        p["grading"]["layers"] = grades
    (path / "project.json").write_text(json.dumps(whole))
    return path, targets


# ---- the judge ----------------------------------------------------------------------------------------------------------------
def frame_now(d):
    status, raw = d.http("GET", "/api/media/status")
    need(status == 200, raw[:300])
    return json.loads(raw)["frame"]


def pictures(video, first, last):
    """The recorded pictures from `first` to `last`, one after another: they are too many to hold."""
    child = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-i", video, "-vf", f"select=between(n\\,{first}\\,{last}),format=rgb24", "-fps_mode", "passthrough",
                              "-f", "rawvideo", "-"], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE)
    try:
        for n in range(first, last + 1):
            whole = child.stdout.read(W * H * 3)
            need(len(whole) == W * H * 3, f"the recording has no picture {n}")
            yield whole
    finally:
        child.stdout.close()
        child.kill()
        child.wait()


def piece(picture, number):
    x, y = cell(number)
    return b"".join(picture[3 * (row * W + x):3 * (row * W + x + CELL_W)] for row in range(y, y + CELL_H))


def judge_targets(names, moving, frames, by_value, rate):
    """Whole pictures are compared, so that nothing may show between the cells either."""
    for i, name in enumerate(names):
        looks = len({piece(picture, i) for picture in by_value})
        need(looks >= (2 if ".flip." in name or name == "z_order" else 3), f"{name} set by hand to six values gives only {looks} different pictures: this proves nothing")
    wrong, late, seen = {}, 0, [0] * len(VALUES)
    for frame, picture in zip(frames, moving):
        step = step_of(frame, rate)
        seen[step] += 1
        if picture == by_value[step]:
            continue
        bad = [name for i, name in enumerate(names) if piece(picture, i) != piece(by_value[step], i)]
        late += picture == by_value[step_of(frame - 1, rate)]
        for name in bad or ["the space between the cells"]:
            wrong.setdefault(name, []).append(frame)
    need(min(seen) >= 10, f"the values were on for {seen} pictures")
    need(not wrong, "%d of %d pictures are not what the same values set by hand draw (%d of them are the picture before): %s"
         % (len({n for frames in wrong.values() for n in frames}), len(frames), late, "; ".join("%s in %d, first in frame %d" % (k, len(v), v[0]) for k, v in wrong.items())))


def judge_curves(greys, frames, rate, zero):
    """`greys` has for every frame the middle of every white cell."""
    skip = round(float(rate) * 2)                         # smoothing began before the first picture that is read
    for j, (name, row) in enumerate(CURVES):
        wanted = expected_grey(row, frames, rate, zero)
        near = lambda got, want: abs(got - want) <= 1.6   # one code for the color, half a one for the opacity's own rounding
        # On the edge of a step a millionth decides, and the beat's place is told in millionths.
        off = [(n, round(w, 1), g[j]) for i, (n, w, g) in enumerate(zip(frames, wanted, greys)) if not near(g[j], w) and i >= (skip if name == "smooth" else 0)
               and not (name == "beat" and min((n - zero) % (rate / 2), rate / 2 - (n - zero) % (rate / 2)) < Fraction(1, 1000))]
        need(max(g[j] for g in greys) - min(g[j] for g in greys) > 60, f"the curve {name} hardly moves")
        need(not off, f"the curve {name} is wrong in {len(off)} of {len(frames)} pictures (frame, wanted, seen): {off[:6]}")


def beat_zero(d, rate):
    """The frame of beat 0, from the clock's own answer."""
    d.feed("clock", "tempo", str(BPM), "beats=4", "bars=4")
    end = time.monotonic() + 9
    while (told := json.loads(d.feed("clock", "list", "--json"))).get("tempo", {}).get("position", 0) <= 0:
        need(time.monotonic() < end, "the beat does not run")
        time.sleep(0.05)
    return round(told["frame"] - Fraction(told["tempo"]["position"], ONE) * rate * 60 / BPM)


def exercise(part, rate):
    path, targets = fixture(part, rate)
    names, video, plan = [row[0] for row in targets], path.parent / "motion.mkv", Run(path.parent)
    routes = len(names) or len(CURVES)
    try:
        d = Daemon(plan, str(path), "--record-program", str(video), "--record-codec", "ffv1", "--record-on-start", pin_cores=0)
        zero = beat_zero(d, rate) if part == "curves" else 0
        time.sleep(1)
        first = recorder(d)
        before, saved = d.agent("show.get", {})["revision"], d.agent("scenes.layers", {"scene": str(MOVING)})
        begin = frame_now(d)
        time.sleep(SECONDS)
        end = frame_now(d) - 1
        now = d.agent("show.get", {})["revision"]
        need(now == before, f"the curves changed the show from revision {before} to {now}")
        need(d.agent("scenes.layers", {"scene": str(MOVING)})["layers"] == saved["layers"], "a curve changed the operator's own values")
        rows = {r["metric"]: r.get("value") for r in d.agent("stats.get", {})["rows"]}
        need(int(rows["show.modulations"]) == routes, f"{rows['show.modulations']} routes run, not {routes}")
        still = []
        for n in range(len(VALUES) if names else 0):
            d.cut(INPUT + 1 + n)
            on = frame_now(d)
            while (seen := frame_now(d)) < on + 6:
                time.sleep(0.02)
            still.append(seen - 1)
        time.sleep(0.2)
        need(recorder(d) == first, "the recorder left out or repeated a picture, so this run cannot judge the curves")
        d.stop()
    finally:
        plan.close()
    frames = range(begin, end + 1)
    by_value = [next(pictures(video, n - first, n - first)) for n in still]
    moving = pictures(video, begin - first, end - first)
    if names:
        judge_targets(names, moving, frames, by_value, rate)
    else:
        middles = [3 * ((y + CELL_H // 2) * W + x + CELL_W // 2) for x, y in map(cell, range(len(CURVES)))]
        judge_curves([[picture[at] for at in middles] for picture in moving], frames, rate, zero)
    video.unlink()
    what = f"{len(names)} targets on every one of them as set by hand" if names else f"{len(CURVES)} kinds of curves on every one of them as computed"
    print(f"PASS {part}: {len(frames)} pictures of {W}x{H} at {float(rate):.2f}, {what}; {rows.get('show.modulation_us')} us a picture for {routes} routes; "
          f"revision {before} throughout", flush=True)


# ---- a helper's own control ---------------------------------------------------------------------------------------------------
SHADER = """/*{ "ISFVSN":"2", "INPUTS":[{"NAME":"inputImage","TYPE":"image"}, {"NAME":"fill","TYPE":"float","MIN":0,"MAX":1,"DEFAULT":0.0}] }*/
void main() { gl_FragColor = vec4(fill, 0.0, 0.25, IMG_THIS_PIXEL(inputImage).a); }
"""


def judge_helper(points, frames, rate):
    """The helper's picture is one frame behind. If it misses its turn the layer is plain: white here."""
    drawn, plain = [0] * len(VALUES), 0
    for frame, (r, g, b) in zip(frames, points):
        if min(r, g, b) >= 253:
            plain += 1
            continue
        step = step_of(frame - 1, rate)
        need(abs(r - VALUES[step] * 255 / ONE) <= 2 and g <= 2 and abs(b - 64) <= 2, f"frame {frame} shows {(r, g, b)}, not the fill of the frame before, {VALUES[step] * 255 // ONE}")
        drawn[step] += 1
    need(min(drawn) >= 5 and sum(drawn) >= len(frames) // 2, f"the helper drew {drawn} pictures of the six values, and {plain} were plain")
    return sum(drawn), plain


def helper(rate):
    path = ROOT / "helper" / "motion.freemix"
    path.parent.mkdir()
    whole = new_show(path, rate, [(INPUT, shown(MOVING))])
    p = whole["project"]
    p["main_mix"].update(desired_program=dict(value=INPUT), desired_preview=dict(value=1))
    layer = dict(id=dict(value=1), name="Shader", source=dict(Input=dict(id=dict(value=WHITE))), enabled=True, opacity=255, z_order=0, geometry=dict(width=W, height=H),
                 modulation=dict(route("fx.0", 1, 1), visual=dict(key="fill", on=True, sound=False, values=[dict(index=0, millionths=0)])))
    p["scenes"].append(dict(id=dict(value=MOVING), name="Moving", layers=[layer], background=dict(red=0, green=0, blue=0, alpha=255)))
    (path / "project.json").write_text(json.dumps(whole))
    where = ROOT / "helper" / "selected"
    where.mkdir(mode=0o700)
    (where / "fill.fs").write_text(SHADER)
    grant = ROOT / "helper" / "visuals.json"
    grant.write_text(json.dumps(dict(version=1, program=str(Path(BIN).resolve() / "freemix-fx-host"), slots=[
        dict(scene=MOVING, layer=1, input=WHITE, key="fill", folder=str(where), leaf="fill.fs", software=True, inputs=1)])))
    grant.chmod(0o600)
    video, plan = path.parent / "motion.mkv", Run(path.parent)
    try:
        d = Daemon(plan, str(path), "--visual-plugins", str(grant), "--record-program", str(video), "--record-codec", "ffv1", "--record-on-start", pin_cores=0)
        limit = time.monotonic() + 20
        while not any(r["metric"] == "show.visual_processed" and int(r["value"]) >= 40 for r in d.agent("stats.get", {})["rows"]):
            need(time.monotonic() < limit, "the helper does not draw")
            time.sleep(0.2)
        first, begin = recorder(d), frame_now(d)
        time.sleep(SECONDS)
        end = frame_now(d) - 1
        need(recorder(d) == first, "the recorder left out or repeated a picture, so this run cannot judge the curve")
        d.stop()
    finally:
        plan.close()
    middle = 3 * (H // 2 * W + W // 2)
    frames = range(begin, end + 1)
    drawn, plain = judge_helper([tuple(picture[middle:middle + 3]) for picture in pictures(video, begin - first, end - first)], frames, rate)
    video.unlink()
    print(f"PASS helper: {drawn} pictures of the live helper follow the curve of its control, one frame behind, and {plain} are plain; none shows another value", flush=True)


if __name__ == "__main__":
    fast, half = Fraction(60_000, 1_001), Fraction(30_000, 1_001)
    if sys.argv[1:] == ["helper"]:
        helper(half)
    else:
        for name in os.environ.get("MOTION_PARTS", " ".join(PARTS)).split():
            # A grade of six values in turn is worked out anew for every layer and picture.
            exercise(name, Fraction(os.environ.get("MOTION_FPS", half if name in ("grade", "tones") else fast)))
