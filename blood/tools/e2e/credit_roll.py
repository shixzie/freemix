"""The run behind credit_roll.sh. Two lines of large letters roll through a box over black. Of each recorded picture
only the first and the last row with ink in the box are used, so neither the letters nor the coder matter. The letters
have an outline and a shadow, which reach out of the lines and must be gone at the end as well."""
import json, os, secrets, subprocess, sys, time
from data_daemon import BIN, Daemon
from hostile_wire import Control
from program_film import whole_film

ROOT = os.environ["FM_WORK"] + "/roll"
W, H, TITLE, SPEED = 320, 180, 40, 120
BOX_Y, BOX_H, SIZE, LINE, SHADOW = 10, 160, 56, 56, 6
TEXT = "HH\nHH"
# Pictures between a take and the first ink, at most: a line has some space above its letters.
LEAD = 16
# Pixels between two rounds: the box must stay empty for more than LEAD pictures, or a round begins in the tail of the last.
GAP = 48
# The background is 128 and the letters 255. Coding noise reaches 129.
INK = 192


class Plan:
    """What `Daemon` wants to know."""
    RUN, SECRETS = ROOT, {}
    keys = {k: secrets.token_hex(24) for k in ("operator", "viewer", "admin")}
    daemons, said = [], []

    def fail(self, why):
        for d in self.daemons:
            if d.child.poll() is None: d.child.kill()
        sys.exit("FAIL " + why)


P = Plan()


def need(ok, why):
    if not ok: P.fail(why)


def run(*words):
    r = subprocess.run(words, stdin=subprocess.DEVNULL, capture_output=True)
    need(r.returncode == 0, "%s: %s" % (words[0], r.stderr.decode()[-500:]))
    return r.stdout


def new_show(name, rate):
    """Program is one grey, luma 128, so whatever is much brighter is the title."""
    bundle = "%s/%s.freemix" % (ROOT, name)
    run(BIN + "/freemix-cli", "new", bundle)
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, fps = whole["project"], {"num": rate[0], "den": rate[1]}
    p["settings"]["frame_rate"] = fps
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=fps)
    next(r for r in p["inputs"] if r["id"]["value"] == 1)["kind"] = "Color"
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)
    return bundle


def credits(d, roll):
    """The title, off air: one field, and one ticker that rolls. The edge is as bright as the letters, so that it counts as
    ink, and the lines are as low as they may be."""
    white = {"red": 255, "green": 255, "blue": 255, "alpha": 255}
    d.agent("designs.create", {"title": str(TITLE), "name": "Credits", "preset": "blank", "width": W, "height": H}, "edit")
    d.agent("designs.putField", {"title": str(TITLE), "field": "1", "name": "Credits", "exposed": True, "text": TEXT}, "edit")
    d.agent("designs.putElement", {"title": str(TITLE), "definition": {
        "element": "1", "name": "Credits", "x": 0, "y": BOX_Y, "width": W, "height": BOX_H, "z": 0, "visible": True, "opacity": 255,
        "style": {"family": "Sans", "weight": "bold", "size": SIZE, "color": white, "spacing": 0, "lineHeight": LINE, "horizontal": "center", "vertical": "start",
                  "fitMin": 0, "widthPermille": 1000, "maxLines": 0, "ellipsis": "",
                  "outline": {"color": white, "width": 2}, "shadow": {"color": white, "x": 0, "y": SHADOW}},
        "content": {"kind": "ticker", "field": "1", "right": False, "roll": roll, "speed": SPEED, "gap": GAP, "atMs": "0"}}}, "edit")
    page = d.agent("designs.elements", {"title": str(TITLE), "at": d.agent("designs.get", {"title": str(TITLE)})["revision"]})
    content = page["rows"][0]["content"]
    need(content["roll"] == roll and content["right"] is False, "the design is read back as %r" % content)


def switch(d, name, what, **body):
    d.serial += 1
    code, said = d.http("POST", "/api/switch/" + what, dict(body, idempotency_key="roll-%d-%d" % (d.port, d.serial)))
    need(code == 200, "%s: %s is refused: %d %r" % (name, what, code, said[:200]))


def take(d): d.agent("titles.take", {"title": str(TITLE), "titleRevision": d.title(TITLE)["titleRevision"], "channel": 1}, "switch")


def ended(d, seconds=1.0):
    """The titles that the newest sample of the inputs names, as Studio hears them; None without a sample."""
    link = Control(d.control, d.keys["admin"])
    try: said = [body for kind, body in link.told(seconds) if kind == "InputAvailability"]
    finally: link.close()
    return said[-1].get("ended_rolls", []) if said else None


def hears(d, want, what, limit=20):
    end = time.monotonic() + limit
    while (got := ended(d)) != want: need(time.monotonic() < end, "%s: the client is told %r and not %r" % (what, got, want))


def stands(d, name, limit=20):
    """The title is on Preview, off air. The roll stands there with its first line at the top of its box and the box full.
    Program has nothing of it: the recording shows that."""
    seen, end = [], time.monotonic() + limit
    while time.monotonic() < end and len(seen) < 5:
        code, body = d.http("GET", "/api/monitor/preview")
        r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", "-", "-vf", "scale=%d:%d" % (W, H), "-f", "rawvideo", "-pix_fmt", "gray", "-"], input=body, capture_output=True)
        ink = [y for y in range(H) if max(r.stdout[y * W:(y + 1) * W]) > 128] if code == 200 and len(r.stdout) == W * H else None
        # The last source is still there at first, and one row either way is the scaling.
        full = bool(ink) and abs(ink[0] - BOX_Y) <= 1 and BOX_Y + LINE < ink[-1] < BOX_Y + BOX_H
        seen = seen + [ink] if full else []
        time.sleep(0.1)
    need(len(seen) == 5 and all(ink == seen[0] for ink in seen), "%s: Preview shows the rows %r" % (name, ink and (ink[0], ink[-1])))


def pictures(path, rate):
    """By the number of its frame, the first and the last row of the box with ink, or None for an empty one."""
    rows = run("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0", path).decode().split()
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-")
    need(rows and len(raw) == len(rows) * W * H, "%d pictures and %d bytes" % (len(rows), len(raw)))
    out = {}
    for i, at in enumerate(rows):
        ink = [y for y in range(H) if max(raw[(i * H + y) * W:(i * H + y + 1) * W]) > INK]
        out[round(float(at.strip(",")) * rate[0] / rate[1])] = (ink[0], ink[-1]) if ink else None
    return out


def way(frame, rate): return frame * SPEED * rate[1] // rate[0]


def follow(seen, first, rate, inked):
    """The pictures of one round, which began before the frame `first`, the first with ink. Returns what a right roll shows in
    each and how many pictures show it."""
    best = (0, 0, {})
    # The take is some frames before the first ink; the fraction of a pixel depends on it.
    for start in range(first - LEAD, first + 1):
        want = {}
        for n in seen:
            d = way(n - start, rate)
            if n < start or d >= BOX_H + inked["height"] + GAP: continue
            top, bottom = max(BOX_H - d + inked["above"], 0), min(BOX_H - d + inked["below"], BOX_H - 1)
            want[n] = (BOX_Y + top, BOX_Y + bottom) if top < BOX_H and bottom >= 0 else None
        good = sum(seen[n] == want[n] for n in want)
        best = max(best, (good, start, want), key=lambda row: row[0])
    return best


def shape(seen, first):
    """Where the ink of the whole text begins and ends below its own top, read from the pictures: the last row leaves at the
    top of the box, and the lines are evenly set."""
    rows = [seen[n] for n in sorted(seen) if n >= first and seen[n]]
    whole = [b - a + 1 for a, b in rows if a > BOX_Y and b < BOX_Y + BOX_H - 1]
    need(whole and max(whole) - min(whole) <= 1, "the text is never whole in the box, or changes its height: %r" % sorted(set(whole)))
    return max(set(whole), key=whole.count)


def case(name, rate, roll, cut=False):
    """`cut` takes the title from Preview to Program and back, where the full box of Preview would flash; otherwise it goes on
    an overlay."""
    on = (lambda: switch(d, name, "cut")) if cut else (lambda: take(d))
    off = on if cut else (lambda: d.agent("titles.takeOff", {"title": str(TITLE)}, "switch"))
    path = "%s/%s.mkv" % (ROOT, name)
    d = Daemon(P, new_show(name, rate), "--record-program", path, "--record-on-start")
    credits(d, roll)
    hears(d, [], "%s: off air" % name)
    switch(d, name, "preview", input=TITLE)
    stands(d, name)
    on()
    time.sleep(4)
    if roll == "once":
        hears(d, [TITLE], "%s: after its end" % name)
        off()                                   # an overlay that were off by itself would refuse it and end this run
        hears(d, [], "%s: taken off" % name)
        if cut: stands(d, name)                 # the cut put it back on Preview: it stands there again
        on()                                    # it runs again from its start
        time.sleep(0.5)
        need(ended(d, 0.7) in ([], None), "%s: the second run is called ended while it runs" % name)
        time.sleep(3.5)
        hears(d, [TITLE], "%s: after its second end" % name)
    else:
        time.sleep(3)
        need(not ended(d), "%s: a roll that repeats is called ended" % name)
    d.stop()
    print("PASS %s: %s" % (name, judge(name, pictures(whole_film(path), rate), rate, roll)), flush=True)


def judge(name, seen, rate, roll):
    """What the recording shows, in words."""
    order = sorted(seen)
    starts = [b for a, b in zip(order, order[1:]) if seen[a] is None and seen[b]]
    need(len(starts) >= 2, "%s: %d rounds in the recording" % (name, len(starts)))
    tall = shape(seen, starts[0])
    said = []
    for at, first in enumerate(starts[:2]):
        until = starts[at + 1] if at + 1 < len(starts) else order[-1] + 1
        part = {n: seen[n] for n in order if first - LEAD <= n < until}
        need(part[first][1] == BOX_Y + BOX_H - 1 and part[first][0] > BOX_Y + BOX_H - 12, "%s: the text does not come in at the lower edge: %r" % (name, part[first]))
        # Of the space above the letters in their line nothing is known, so each is tried.
        best = max((follow(part, first, rate, {"above": up, "below": up + tall - 1, "height": 2 * SIZE * 5 // 4}) for up in range(0, SIZE // 2)), key=lambda row: row[0])
        good, start, want = best
        steps = [part[a][0] - part[b][0] for a, b in zip(sorted(part), sorted(part)[1:]) if part[a] and part[b] and part[b][0] > BOX_Y]
        # A busy machine may hold one picture, which is then in the wrong place and followed by a double step.
        need(good >= len(want) - 1, "%s, round %d: %d of %d pictures are where an even roll has them; steps %r" % (name, at + 1, good, len(want), steps))
        base = SPEED * rate[1] // rate[0]
        held = sum(s == 0 for s in steps)
        need(len(steps) > 20 and held <= 1 and sum(s not in (base, base + 1) for s in steps) <= 2, "%s, round %d: the steps are %r" % (name, at + 1, steps))
        inked = [n for n in sorted(part) if part[n]]
        seconds = (inked[-1] - inked[0] + 1) * rate[1] / rate[0]
        need(abs(seconds - (BOX_H + tall) / SPEED) < 3 * rate[1] / rate[0], "%s, round %d: %.3f s from the first ink to the last" % (name, at + 1, seconds))
        if roll == "once":
            rest = [n for n in part if n > inked[-1]]
            need(len(rest) > rate[0] / rate[1] and not any(part[n] for n in rest), "%s: only %d empty pictures after the end" % (name, len(rest)))
        said.append("%d pictures, steps %s, %d held, %.2f s" % (len(want), sorted(set(steps)), held, seconds))
    if roll != "once":
        apart = (starts[1] - starts[0]) * rate[1] / rate[0] * SPEED
        # Box, two lines and gap: the lines are 5/4 or 9/8 of the letters, by the face.
        need(BOX_H + 2 * SIZE + GAP <= apart <= BOX_H + 3 * SIZE + GAP, "%s: the second round comes after %.0f pixels" % (name, apart))
        said.append("a round of %.0f pixels" % apart)
    return "; ".join(said)


if __name__ == "__main__":
    os.makedirs(ROOT + "/home")
    case("once-5994", (60000, 1001), "once")
    case("once-2997", (30000, 1001), "once")
    case("once-25", (25, 1), "once", cut=True)
    case("again-5994", (60000, 1001), "repeat")
