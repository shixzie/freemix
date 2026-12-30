"""The run behind layers_in_passes.sh. A scene is one colour over the whole canvas, tiles that lie half under the next one, and a
see-through colour over everything: every tile shows the ground's order, its own colour and the last layer's. All colours are flat.

Why 33 and 10. A plain colour is held as a picture of the whole canvas, however small its layer is: 1920 * 1080 * 4 = 8,294,400 bytes,
3840 * 2160 * 4 = 33,177,600. A scene draws what it holds before the next picture could pass 268,435,456 bytes: that is room for
32.4 pictures and for 8.1.
  At rest: before layer 33 there are 32 and one more would be 33 > 32.4; before layer 9 there are 8, and 9 > 8.1. One more pass each.
  In the fade the first scene's picture is held as well while the second is drawn: before its layer 32, 1 + 31 + 1 = 33 > 32.4, and
  before its layer 8, 1 + 7 + 1 = 9 > 8.1. One more pass each, in both scenes.
  30 and 6 layers would fit in one pass, also in the fade: 1 + 29 + 1 = 31 and 1 + 5 + 1 = 7.
Before this was drawn in parts, a picture had min(512, 268,435,456 / canvas) = 32 and 8 visits, and Program at rest took 3 and one for
each layer: 36 > 32 and 13 > 8. So both shows must fail there with GraphLimit, before the fade begins."""
import copy, json, os, random, subprocess, sys, time
from program_film import film_parts

COLS, ROWS = 8, 4
SMALL = (COLS * 12, ROWS * 12)                          # the recording is judged at this size: a cell is 12 pixels wide
OFF, MIXED, RATE, FADE_MS = 8, 3, 10, 4000              # codes that a colour may be off; pictures inside the fade that must be there
VEIL = 96                                               # the opacity of the last layer, of 255
COLOURS = [(200, 40, 40), (40, 170, 60), (50, 70, 210), (220, 190, 40), (30, 160, 190), (170, 60, 180), (230, 230, 225), (60, 45, 35), (235, 120, 30)]
SHOWS = {"1920x1080, 33 layers": (1920, 1080, 33), "3840x2160, 10 layers": (3840, 2160, 10)}


def colour(scene, layer):
    """Neighbours differ, and so do the two scenes in every place."""
    return COLOURS[(layer * 2 + scene * 5) % len(COLOURS)]


def want(scene, count, left_out=None, swapped=False, veil=True):
    """{cell: colour} of the cells that are judged: the ground in cell 0, then a tile in each."""
    out = {}
    for cell in range(count - 1):
        shown = cell + 1 if swapped and 0 < cell < count - 2 and cell % COLS < COLS - 1 else cell
        if shown == left_out: shown = max(0, cell - 1) if cell % COLS else 0
        c, v = colour(scene, shown), colour(scene, count - 1)
        out[cell] = tuple(a + (b - a) * VEIL / 255 for a, b in zip(c, v)) if veil else c
    return out


def cells(picture, count):
    """The middle of each judged cell of a small rgb24 picture."""
    out = {}
    for cell in range(count - 1):
        x, y = cell % COLS * 12, cell // COLS * 12
        spots = [((y + dy) * SMALL[0] + x + dx) * 3 for dy in range(5, 8) for dx in range(5, 8)]
        out[cell] = tuple(sum(picture[s + k] for s in spots) / len(spots) for k in range(3))
    return out


def judge(got, first, second):
    """How far `got` is on the way from one scene to the other, and the cell that is the most codes off that."""
    pairs = [(g, a, b) for cell in got for g, a, b in zip(got[cell], first[cell], second[cell])]
    way = sum((g - a) * (b - a) for g, a, b in pairs) / sum((b - a) ** 2 for _, a, b in pairs)
    way = min(1., max(0., way))
    off, cell = max((max(abs(g - a - (b - a) * way) for g, a, b in zip(got[c], first[c], second[c])), c) for c in got)
    return way, off, cell


def verdict(pictures, count):
    """What is wrong with a recording, or an empty text."""
    first, second = want(0, count), want(1, count)
    seen = [judge(cells(p, count), first, second) for p in pictures]
    if not seen: return "the recording has no picture"
    for n, (way, off, cell) in enumerate(seen):
        if off > OFF: return "picture %d of %d: the cell of layer %d is %.0f codes off (%.0f%% of the way to the second scene): %r" % (
            n, len(seen), cell + 1, off, 100 * way, tuple(round(v) for v in cells(pictures[n], count)[cell]))
    ways = [way for way, _, _ in seen]
    if ways[0] > .02 or ways[-1] < .98: return "it begins %.0f%% and ends %.0f%% of the way from the first scene to the second" % (100 * ways[0], 100 * ways[-1])
    inside = [w for w in ways if .05 < w < .95]
    if len(inside) < MIXED: return "only %d pictures lie inside the fade: %s" % (len(inside), " ".join("%.2f" % w for w in ways))
    if any(b < a - .02 for a, b in zip(ways, ways[1:])): return "the fade goes back: %s" % " ".join("%.2f" % w for w in ways)
    print("  %d pictures, %d of them inside the fade, a colour is at most %.1f codes off" % (len(seen), len(inside), max(off for _, off, _ in seen)), flush=True)
    return ""


# ---- the judge against itself -----------------------------------------------
def paint(shades, dice):
    out = bytearray(SMALL[0] * SMALL[1] * 3)
    for y in range(SMALL[1]):
        for x in range(SMALL[0]):
            c = shades.get(y // 12 * COLS + x // 12, (0, 0, 0))
            out[(y * SMALL[0] + x) * 3:(y * SMALL[0] + x) * 3 + 3] = bytes(min(255, max(0, round(v + dice.choice((-2, 0, 2))))) for v in c)
    return bytes(out)


def self_test():
    dice, blind = random.Random(3), []
    for name, (_, _, count) in SHOWS.items():
        for a in range(count - 1):
            if max(abs(p - q) for p, q in zip(want(0, count)[a], want(1, count)[a])) < 25: sys.exit("FAIL %s: cell %d looks alike in both scenes" % (name, a))

        def film(ways, **wrong):
            a, b = want(0, count, **wrong), want(1, count, **wrong)
            return [paint({c: tuple(p + (q - p) * w for p, q in zip(a[c], b[c])) for c in a}, dice) for w in ways]
        right = [0, 0, .1, .3, .5, .7, .9, 1, 1]
        why = verdict(film(right), count)
        if why: sys.exit("FAIL %s: a right recording is refused: %s" % (name, why))
        bad = {"a layer left out at %d" % n: film(right, left_out=n) for n in range(1, count - 1)}
        bad.update({"the tiles in the wrong order": film(right, swapped=True), "no last layer": film(right, veil=False), "a cut": film([0, 0, 1, 1]),
                    "it stops inside the fade": film(right[:5]), "nothing": [], "black": film(right[:-1]) + [bytes(SMALL[0] * SMALL[1] * 3)], "back again": film([0, .3, .6, .4, .8, 1])})
        blind += ["%s: %s" % (name, what) for what, pictures in bad.items() if not verdict(pictures, count)]
    if blind: sys.exit("FAIL the judge does not see: " + "; ".join(blind))
    print("PASS self-test")


# ---- the run ----------------------------------------------------------------
def scene(number, count, w, h):
    wide, high, rows = w // COLS, h // ROWS, []
    for n in range(count):
        x, y = n % COLS * wide, n // COLS * high
        # A tile reaches past the middle of the next cell, where the next tile has to hide it.
        box = (0, 0, w, h) if n in (0, count - 1) else (x, y, wide * 9 // 5, high)
        rows.append({"id": {"value": n + 1}, "name": "Layer %d" % (n + 1), "source": {"Input": {"id": {"value": 3 + COLOURS.index(colour(number, n))}}}, "enabled": True,
                     "geometry": {"translation_x": box[0], "translation_y": box[1], "width": box[2], "height": box[3], "rotation": "Deg0", "tilt_millidegrees": 0, "anchor": {"x": 5000, "y": 5000}},
                     "opacity": VEIL if n == count - 1 else 255, "z_order": n})
    return {"id": {"value": number + 1}, "name": "Scene %d" % (number + 1), "background": {"red": 0, "green": 0, "blue": 0, "alpha": 255}, "layers": rows, "animation": {"tracks": []}}


def new_show(program, bundle, w, h, count):
    subprocess.run([program, "new", bundle], check=True, stdout=subprocess.DEVNULL)
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": RATE, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": w, "height": h}, rate=rate)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    kinds = [("Scene %d" % n, {"Scene": {"scene_id": {"value": n}}}) for n in (1, 2)]
    # A plain colour is held as a picture of the whole canvas, however small its layer is.
    kinds += [("Colour %d" % n, {"Simulated": {"video": {"Solid": dict(zip(("red", "green", "blue", "alpha"), c + (255,)))}, "audio": "Silence", "video_format": {}}}) for n, c in enumerate(COLOURS, 1)]
    p["inputs"] = [dict(copy.deepcopy(row), id={"value": n}, name=name, kind=kind) for n, (name, kind) in enumerate(kinds, 1)]
    p["input_audio_strips"] = [dict(copy.deepcopy(strip), input={"value": n}) for n in range(1, len(kinds) + 1)]
    p["scenes"] = [scene(n, count, w, h) for n in (0, 1)]
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    for output in p["outputs"]: output["video_source"] = output["audio_source"] = {"value": 1}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)


def recorder(d):
    status, raw = d.http("GET", "/api/media/status")
    if status != 200: d.bad("/api/media/status: %d %r" % (status, raw[:300]))
    return next(r for r in json.loads(raw)["destinations"] if r["kind"] == "recorder" and r["id"] == 1)


def pictures(path):
    small = "scale=%d:%d:flags=area:in_color_matrix=bt709:in_range=limited,format=rgb24" % SMALL
    size = SMALL[0] * SMALL[1] * 3
    out = []
    for one in film_parts(path):
        r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", one, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", small, "-f", "rawvideo", "-"], capture_output=True)
        if r.returncode: raise RuntimeError("ffmpeg: %s" % r.stderr.decode(errors="replace")[-500:])
        out += [r.stdout[at:at + size] for at in range(0, len(r.stdout) - size + 1, size)]
    return out


def show(name, w, h, count, root):
    """What is wrong with this show, or an empty text."""
    from data_daemon import BIN, Daemon, Run
    run = Run(root)
    os.makedirs(run.RUN + "/home")
    new_show(BIN + "/freemix-cli", run.RUN + "/show.freemix", w, h, count)
    path = run.RUN + "/program.mkv"
    try:
        d = Daemon(run, run.RUN + "/show.freemix", "--record-program", path, "--record-on-start")

        def ended(when):
            row = recorder(d)
            if row["state"] != "failed" and not row.get("fault"): return ""
            return "%s the recording is %s: %s" % (when, row["state"], row.get("fault"))
        time.sleep(3)
        why = ended("with the first scene on Program")
        if why: return why
        status, raw = d.http("POST", "/api/switch/transition", {"idempotency_key": "layers-fade", "kind": "fade", "duration_ms": FADE_MS, "input": 2})
        if status != 200: d.bad("the fade: %d %r" % (status, raw[:300]))
        # A slow computer needs longer than the clock says: wait for the show, not for a time.
        end = time.monotonic() + 60
        while d.program() != 2:
            why = ended("during the fade")
            if why: return why
            if time.monotonic() > end: return "the fade has not ended after 60 s"
            time.sleep(.2)
        time.sleep(3)
        why = ended("after the fade")
        if why: return why
        d.stop()
        with open(d.log) as f: said = [line.strip() for line in f if "short of time" in line or "could not keep up" in line]
        for line in said: print("  the daemon says: " + line, flush=True)
    finally:
        run.close()
    return verdict(pictures(path), count)


def main():
    failed = []
    for n, (name, (w, h, count)) in enumerate(SHOWS.items(), 1):
        print("== %s on Program, and a fade to as many" % name, flush=True)
        why = show(name, w, h, count, "%s/layers%d" % (os.environ["FM_WORK"], n))
        print("%s %s%s" % ("FAIL" if why else "PASS", name, why and ": " + why), flush=True)
        if why: failed.append(name)
    if failed: sys.exit("FAIL layers_in_passes: " + "; ".join(failed))


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]: self_test()
    elif sys.argv[1:]: sys.exit("usage: layers_in_passes.sh [--self-test]")
    else: main()
