"""The run behind multiview_walls.sh.

Every wall picture names the frame of the show it was drawn on, and Program is recorded, one picture a frame. So each wall
picture is held to the recording of that same frame: which input was on Program, which picture of its movie, and with that the
tally. Every other movie goes on by one picture a frame, but for the ticks on which the daemon says that it was not ready. A
wall whose movies stand still, or whose tally comes one frame after the cut, is wrong. How long a picture takes to a panel is not measured: this script runs beside other work."""
import bisect, collections, os, random, sys, threading, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
from hostile_wire import version
from schedule_media import checksum
from switcher_kit import WORK, Daemon, Session, check, code, judged, luma, must, new_show, note, qoi, run

SECONDS, CUTS, CLICKS = 180, 25, 60               # goes on until all three are reached
LENGTH, CLIP = 4000, WORK + "/program.mp4"
ACROSS, DOWN, CELL_W, CELL_H = 640, 360, 160, 180  # four cells by two; a picture is 160x90 in the middle of its cell
INPUTS = range(1, 7)
MARK = {n: 8 * n for n in INPUTS}
TONE = {1: 400, 2: 700}
WALLS = {1: ["program", "preview", "1", "2", "3", "4", "5", "6"], 2: ["mix:2", "6", "5", "4", "3", "2", "1", "program"]}
METERS = {"program", "2"}                         # on wall 1. Input 1 has sound too, and no meter
BLACK, GREEN = b"\0\0\0", b"\0\xdc\0"        # the lower part of a meter's bar


def corner(k):
    return k % 4 * CELL_W, k // 4 * CELL_H


class Wall:
    """One picture of a wall, taken apart."""

    def __init__(self, slot, frame, at, picture):
        self.slot, self.frame, self.at = slot, frame, at
        raw = qoi(picture, ACROSS, DOWN)
        at = lambda x, y: raw[(y * ACROSS + x) * 3:][:3]
        self.source, self.tally, self.meter, self.bare = [], [], set(), []
        for k, name in enumerate(WALLS[slot]):
            left, top = corner(k)
            # The band of the numbered picture at half size. Row 53 lies below the meters and the safe area's line.
            bits = [at(left + 5 * i + 2, top + 53)[1] for i in range(32)]
            value = int("".join("1" if b > 128 else "0" for b in bits), 2)
            mark, number = value >> 24, value >> 12 & 0xfff
            good = value & 0xfff == checksum(mark, number) and all(b < 60 or b > 190 for b in bits)
            self.source.append((mark // 8, number) if good and mark % 8 == 0 else None)
            edge = {at(left + x, top + y) for x, y in ((0, 0), (1, 90), (CELL_W - 1, 30), (CELL_W - 2, 150), (80, 1), (80, CELL_H - 1))}
            self.tally.append("red" if edge == {b"\xff\0\0"} else "green" if edge == {b"\0\xff\0"} else "none" if not edge & {b"\xff\0\0", b"\0\xff\0"} else "torn")
            if any(at(left + CELL_W - 10, top + y) == GREEN for y in range(8, 52)):
                self.meter.add(name)
            # Between the edge and the picture, where labels stand.
            self.bare.append(all(raw[((top + y) * ACROSS + left + 3) * 3:][:117 * 3] == BLACK * 117 for y in range(3, 20)))

    def shows(self, state, movies=None):
        """What is wrong with this wall if the show is in `state`, or None. `movies` has the picture that an input must be at."""
        program, preview, mix = state
        want = {"program": program, "preview": preview, "mix:2": mix} | {str(n): n for n in INPUTS}
        numbers = {name: s for name, s in zip(WALLS[self.slot], self.source)}
        for name, tally in zip(WALLS[self.slot], self.tally):
            if numbers[name] is None or numbers[name][0] != want[name]:
                return "cell %s shows input %s, not %d" % (name, numbers[name] and numbers[name][0], want[name])
            number = (movies or {}).get(want[name], numbers[str(want[name])][1])
            if numbers[name][1] != number:
                return "cell %s shows picture %d of input %d, not %d" % (name, numbers[name][1], want[name], number)
            right = "none" if name == "mix:2" else "red" if want[name] == program else "green" if want[name] == preview else "none"
            if tally != right:
                return "cell %s (input %d) has tally %s, not %s" % (name, want[name], tally, right)
        return None


class Panel(threading.Thread):
    """Reads one wall as fast as the daemon gives its pictures. They are taken apart later, so that this does not hold up the
    reading."""

    def __init__(self, port, slot):
        super().__init__(daemon=True)
        self.slot, self.session, self.seen, self.on, self.why = slot, Session(port), [], True, None

    def run(self):
        try:
            while self.on:
                self.seen.append((self.slot, *self.session.wall(self.slot, ACROSS, DOWN)))
                time.sleep(0.05)
        except BaseException as why:
            self.why = why


class Operator:
    def __init__(self, d):
        self.d, self.hand, self.count = d, Session(d.control, "Operator"), 0
        self.state = (1, 2, 4)
        # (state, asked at, frame of the show after the answer, answered at, what)
        self.orders = [(self.state, 0, -1, 0, "the start")]
        self.refused, self.taken = {}, 0
        self.cut_on = -1                            # the frame of the show after the last cut

    def buses(self):
        now = self.d.status()
        return (now["desired_program"], now["desired_preview"]), now["frame"]

    def done(self, state, asked, what):
        answered = time.monotonic()
        buses, frame = self.buses()
        must("%s gives Program %d and Preview %d" % (what, *state[:2]), buses == state[:2], buses)
        if state != self.state:
            self.orders.append((state, asked, frame, answered, what))
            self.state = state

    def ask(self, operation, session=None, view="Multiview"):
        """One request on the control session. The same name is asked for again while the answer is not final."""
        self.count += 1
        body, end = {"protocol": version(), "request_id": "click%d" % self.count, "operation": operation}, time.monotonic() + 30
        session = session or self.hand
        while time.monotonic() < end:
            kind, said = session.ask("MultiviewRequest", body)
            while kind != "Error" and said.get("request_id") != body["request_id"]:
                kind, said = session.answer(10)
            if kind == "Error":
                if "resource_exhausted" not in str(said) and "rate" not in str(said).lower():
                    return None, str(said)
            elif said["error"] is None or not any(w in said["error"] for w in ("slow", "busy", "unknown", "unavailable", "try again")):
                return said["selected"], said["error"]
            self.d.asked_again("click")
            time.sleep(0.2)
        must("a click gets an answer", False, said)

    def click(self, slot, name, x, y, small=False, view="Multiview"):
        """Clicks one pixel of a cell and holds Program and Preview to what it may do."""
        left, top = corner(WALLS[slot].index(name))
        by = 2 if small else 1
        asked, what = time.monotonic(), "a click on %s of wall %d" % (name, slot)
        selected, error = self.ask({"Preview": {"slot": slot, "view": view, "x": (left + x) // by, "y": (top + y) // by, "width": ACROSS // by, "height": DOWN // by}})
        program, preview, mix = self.state
        if name.isdigit() and int(name) not in (program, preview):
            must(what + " selects it", error is None and str(int(name)) in str(selected), (selected, error))
            self.taken += 1
            self.done((program, int(name), mix), asked, what)
        else:
            must(what + " is refused", selected is None and error, (selected, error))
            self.refused[error] = self.refused.get(error, 0) + 1
            self.done(self.state, asked, what)

    def cut(self):
        # Two cuts within one frame are right, but the first of them is in no picture. Each cut here gets one of its own.
        end = time.monotonic() + 30
        while self.buses()[1] < self.cut_on + 2:
            must("the show goes on after a cut", time.monotonic() < end, self.cut_on)
            time.sleep(0.01)
        asked = time.monotonic()
        self.d.post("/api/switch/cut")
        program, preview, mix = self.state
        self.done((preview, program, mix), asked, "a cut")
        self.cut_on = self.orders[-1][2]

    def other_mix(self, n):
        asked = time.monotonic()
        self.d.order("mixes.configure", "edit,switch", mix=2, name="Two", program=str(n))
        self.done((*self.state[:2], n), asked, "mix 2 shows input %d" % n)


def main():
    pick = random.Random(int(os.environ.get("FM_SEED", "11")))
    bundle = new_show("walls", 15, [(n, "In %d" % n, MARK[n], LENGTH, TONE.get(n, 0)) for n in INPUTS], 1, 2)
    d = Daemon(bundle, "--record-program", CLIP, "--record-on-start")
    d.order("mixes.configure", "edit,switch", mix=2, name="Two", program="4")
    d.order("multiview.set", slot=1, name="One", columns=4, rows=2, cells=WALLS[1], labels=True, tally=True, clocks=True, meters=sorted(METERS))
    d.order("multiview.set", slot=2, name="Two", columns=4, rows=2, cells=WALLS[2], labels=False, tally=True, clocks=False)
    op, first = Operator(d), Session(d.control)
    end = time.monotonic() + 60
    while Wall(1, *first.wall(1, ACROSS, DOWN)).shows(op.state):
        must("all six movies play", time.monotonic() < end, Wall(1, *first.wall(1, ACROSS, DOWN)).shows(op.state))
    first.close()
    panels = [Panel(d.control, slot) for slot in WALLS]
    for panel in panels:
        panel.start()

    end, cuts = time.monotonic() + SECONDS, 0
    while time.monotonic() < end or cuts < CUTS or op.taken < CLICKS:
        must("both panels read on", all(p.is_alive() for p in panels), [p.why for p in panels])
        must("the orders are done before the movies end", time.monotonic() < end + 300 and op.buses()[1] <= LENGTH - 150, "%d cuts and %d clicks" % (cuts, op.taken))
        slot = pick.choice((1, 2))
        # The four corners of a cell belong to it as its middle does.
        spot = pick.choice([(0, 0), (CELL_W - 1, 0), (0, CELL_H - 1), (CELL_W - 1, CELL_H - 1), (80, 90), (pick.randrange(CELL_W), pick.randrange(CELL_H))])
        op.click(slot, pick.choice(WALLS[slot]), *spot, small=pick.random() < 0.3)
        turn = pick.random()
        if turn < 0.3:
            op.cut()
            cuts += 1
        elif turn < 0.36:
            op.other_mix(pick.choice([n for n in INPUTS if n != op.state[2]]))
        time.sleep(pick.random() * 0.8)
    time.sleep(1)
    for panel in panels:
        panel.on = False
        panel.join(60)
    must("the panels read both walls to the end", all(p.why is None and not p.is_alive() for p in panels), [p.why for p in panels])
    note("%d clicks went to Preview; refused: %s" % (op.taken, op.refused))
    note("orders asked again: %s" % (d.again or "none"))

    orders = list(op.orders)

    # ---- who may click, and the view of the inputs alone
    before = op.buses()[0]
    free = next(n for n in INPUTS if n not in before)
    watcher = Session(d.control)
    left, top = corner(WALLS[1].index(str(free)))
    selected, error = op.ask({"Preview": {"slot": 1, "view": "Multiview", "x": left + 5, "y": top + 5, "width": ACROSS, "height": DOWN}}, watcher)
    check("a viewer's click is refused and changes nothing", selected is None and "permission" in str(error) and op.buses()[0] == before, error)
    chief = Session(d.control, "Admin")
    said = op.ask({"Set": {"slot": 2, "definition": {"name": "Two", "columns": 4, "rows": 2, "sources": [{"Input": {"0": int(n)}} if n.isdigit() else {"Mix": {"0": 2}} if n == "mix:2" else "Program" for n in WALLS[2]],
        "confidence": "InputsOnly", "confidence_display": "Separate", "overlays": {"labels": False, "tally": True, "clocks": False, "meters": False}, "audio_meters": []}}}, chief)
    must("wall 2 gets a view of its inputs alone", said[1] is None, said)
    whole, alone = (Wall(2, *watcher.wall(2, ACROSS, DOWN, view)) for view in ("Multiview", "Confidence"))
    check("the view of the inputs alone has every input in its place, with its tally, and nothing of Program or the mix",
          not whole.shows(op.state) and alone.source[0] is None and alone.source[7] is None and [s and s[0] for s in alone.source[1:7]] == [6, 5, 4, 3, 2, 1]
          and alone.tally[1:7] == whole.tally[1:7] and alone.bare[0] and alone.bare[7], (whole.shows(op.state), alone.source, alone.tally))
    op.click(2, "program", 80, 90, view="Confidence")
    op.click(2, str(free), 80, 90, view="Confidence")
    d.stop()
    recorded = [code(raw) for raw in luma(whole_film(CLIP))]
    # The recorder starts with the daemon, and Program is black until the first movie is decoded.
    black = next((i for i, c in enumerate(recorded) if c), 0)
    must("every recorded picture after the black start is one of a movie, whole", all(c and c[0] % 8 == 0 for c in recorded[black:]), recorded[black:].count(None))
    note("%d pictures of Program recorded, the first %d of them black" % (len(recorded), black))
    judge(orders, [Wall(*picture) for panel in panels for picture in panel.seen], [(mark // 8, number) for mark, number in recorded[black:]], d.holes().get("recorder 1", 0), d.starved, d.late.get("recorder 1", 0))


def usual(values):
    return collections.Counter(values).most_common(1)[0][0]


EARLY, LATE = "it shows the cut of the next frame", "it does not show the cut of its own frame"


def compare(orders, seen, recorded, holes=0, starved={}):
    """Holds each wall picture to the recording of Program on its own frame. `holes` are the ticks that the daemon says it left
    out, `starved` those on which an input had no picture ready. (what is wrong, pictures of a cut's own frame a wall, those of
    the frame before a cut, cuts in the recording, ticks that each movie waited, pictures that are twice or missing in the
    recording beside those ticks, and where)"""
    wrong, own, before, waited = [], {1: 0, 2: 0}, {1: 0, 2: 0}, dict.fromkeys(INPUTS, 0)
    cuts = [i for i in range(1, len(recorded)) if recorded[i][0] != recorded[i - 1][0]]
    steps = [b[1] - a[1] for a, b in zip(recorded, recorded[1:]) if a[0] == b[0]]
    gaps = {(a[0], k) for a, b in zip(recorded, recorded[1:]) if a[0] == b[0] for k in range(a[1] + 1, b[1])}
    # A late picture is both: the one before stands in its place, and then its number is missing.
    off, where = max(len(gaps), steps.count(0) - holes - sum(starved.values())), []
    if off:
        where.append("Program's own recording repeats %d pictures and leaves out %d; the daemon left out %d ticks, and inputs were not ready on %s" % (steps.count(0), len(gaps), holes, starved))
    if any(by < 0 for by in steps):
        wrong.append("a movie goes back in Program's own recording")
    path = [recorded[0][0]] + [recorded[i][0] for i in cuts]
    told = [orders[0][0][0]] + [o[0][0] for o in orders if o[4] == "a cut"]
    if path != told:
        k = next((i for i, (a, b) in enumerate(zip(path, told)) if a != b), min(len(path), len(told)))
        return ["Program was cut to %s, but the orders were %s, from order %d on" % (path[k:][:5], told[k:][:5], k)], own, before, cuts, waited, off, where
    after, count = [], 0                            # how many cuts were ordered up to each order
    for o in orders:
        count += o[4] == "a cut"
        after.append(count)
    first = {}
    for i, one in enumerate(recorded):
        first.setdefault(one, i)
    places = [(w, first.get(w.source[WALLS[w.slot].index("program")])) for w in seen]
    if not any(i is not None for _, i in places):
        return ["no wall picture has a Program that is in the recording"], own, before, cuts, waited, off, where
    # Frame numbers and recorded pictures run side by side. Where the recording lacks pictures they move against each other, for
    # all walls from there on: so each wall is held to the distance that most of its neighbours have, never to its own.
    known = sorted((w.frame, w.frame - i) for w, i in places if i is not None)
    shifts, NEAR = {}, 20
    for frame in {w.frame for w in seen}:
        k = bisect.bisect_left(known, (frame, -1 << 40))
        shifts[frame] = (usual(by for _, by in known[max(0, k - NEAR):k] or known[:NEAR]), usual(by for _, by in known[k:k + NEAR] or known[-NEAR:]))
    runs = [shifts[frame][0] for frame in sorted(shifts)]
    moved = sum(abs(b - a) for a, b in zip(runs, runs[1:]))
    if moved > len(gaps):
        off += moved - len(gaps)
        where.append("the walls' frame numbers and the recording move against each other by %d pictures in all" % moved)
    last = {1: -1, 2: -1}
    for wall in seen:
        if wall.source[WALLS[wall.slot].index("program")] in gaps:
            continue                            # just this picture is missing in the recording, and is counted above
        shift, other = shifts[wall.frame]
        if other != shift:
            # Right beside the place where they moved: it is on either side of it, or on a left-out tick that went missing too.
            mine = wall.source[WALLS[wall.slot].index("program")]
            shift = next((by for by in (shift, other, shift + 1) if 0 <= wall.frame - by < len(recorded) and recorded[wall.frame - by] == mine), shift)
        i = wall.frame - shift
        if not 0 <= i < len(recorded):
            wrong.append("wall %d, frame %d is not in the recording" % (wall.slot, wall.frame))
            continue
        if wall.frame < last[wall.slot]:
            wrong.append("wall %d goes back from frame %d to %d" % (wall.slot, last[wall.slot], wall.frame))
        last[wall.slot] = wall.frame
        # Program is the recording's. Preview and mix 2 are in no recording: they are what was ordered between the two cuts, not
        # older than the last order that was confirmed before this frame, and not newer than the last one before it arrived.
        done = sum(c <= i for c in cuts)
        sure = max(k for k, o in enumerate(orders) if o[2] < wall.frame)
        may = max(k for k, o in enumerate(orders) if o[1] < wall.at)
        movies = dict([recorded[i]])
        states = [o[0] for k, o in enumerate(orders) if sure <= k <= may and after[k] == done] or [orders[after.index(done)][0]]
        why = [wall.shows(state, movies) for state in states]
        if all(why):
            # Which way it is wrong, for the reader: it is wrong either way.
            whole = lambda cut: any(wall.shows(o[0]) is None for k, o in enumerate(orders[:may + 1]) if after[k] == cut)
            way = EARLY if i + 1 in cuts and whole(done + 1) else LATE if i in cuts and whole(done - 1) else "neither early nor late"
            wrong.append("wall %d, frame %d, recorded picture %d, %+d frames from the nearest cut: %s; %s" % (
                wall.slot, wall.frame, i, min((i - c for c in cuts), key=abs, default=0), why[0], way))
            continue
        own[wall.slot] += i in cuts
        before[wall.slot] += i + 1 in cuts
    # Both walls together: how each movie went on from one picture that shows it to the next. On a tick that was left out all
    # movies wait, and the recording repeats its picture there. All other waiting has to be in the daemon's count for the input.
    left = [0]
    for old, new in zip(recorded, recorded[1:]):
        left.append(left[-1] + (old == new))
    inside = lambda frame: min(max(frame - shifts[frame][0], 0), len(recorded) - 1)
    for n in INPUTS:
        shown = sorted((w.frame, s[1]) for w in seen for name, s in zip(WALLS[w.slot], w.source) if name == str(n) and s)
        for (f, a), (g, b) in zip(shown, shown[1:]):
            if not 0 <= b - a <= g - f:
                wrong.append("input %d goes from picture %d on frame %d to picture %d on frame %d" % (n, a, f, b, g))
            waited[n] += max(0, g - f - (b - a) - (left[inside(g)] - left[inside(f)]))
        if waited[n] > starved.get(n, 0) + off:
            wrong.append("input %d stood still on the walls on %d ticks that were not left out; the daemon says that it had no picture ready on %d" % (n, waited[n], starved.get(n, 0)))
    return wrong, own, before, cuts, waited, off, where


def judge(orders, seen, recorded, holes, starved, late):
    wrong, own, before, cuts, waited, off, where = compare(orders, seen, recorded, holes, starved)
    for line in wrong[:8] + where:
        note("WRONG " + line)
    one, two = ([w for w in seen if w.slot == slot] for slot in (1, 2))
    note("the daemon left out %d ticks, and its recorder was late for %d pictures. On others the movies waited on the walls %s times; the daemon had no picture ready of input: %s" % (holes, late, waited, starved or "none"))
    judged("every picture of both walls has in every cell the right input and tally for its own frame, by the recording of Program, and every movie runs", wrong, off, off <= late,
          "%d and %d pictures over %d orders, %d of them cuts; %d and %d are of the very frame of a cut, %d and %d of the one before; %d wrong: %d show a cut one frame before Program has it, %d one frame after" % (
              len(one), len(two), len(orders) - 1, len(cuts), own[1], own[2], before[1], before[2], len(wrong), sum(EARLY in w for w in wrong), sum(LATE in w for w in wrong)))
    share = {name: sum(name in w.meter for w in one) / max(1, len(one)) for name in WALLS[1]}
    check("wall 1 has meters on Program and input 2 alone, wall 2 has none", all((share[n] > 0.5) == (n in METERS) and (share[n] == 0 or n in METERS) for n in share) and not any(w.meter for w in two),
          {n: round(s, 2) for n, s in share.items()})
    check("wall 1 has a label in every cell, wall 2 in none", not any(any(w.bare) for w in one) and all(all(w.bare) for w in two))
    check("each wall was read on the very frame of at least 10 cuts", min(own.values()) >= 10, "%d and %d" % (own[1], own[2]))


# ------------------------------------------------------------------ the judge judged

def self_test():
    """Walls made up here. The right ones pass, and each with a fault in it is refused."""
    orders, recorded, states, state = [((1, 2, 4), 0, -1, 0, "the start")], [], [], (1, 2, 4)
    for i in range(600):
        if i % 25 == 24:
            free = next(n for n in INPUTS if n not in state[:2])
            state = (state[0], free, state[2])
            orders.append((state, i, i, i, "a click"))
        elif i and i % 25 == 0:
            state = (state[1], state[0], state[2])
            orders.append((state, i - 0.7, i, i, "a cut"))
        states.append(state)
        recorded.append((state[0], 100 + i - (i + 15) // 25))  # one frame in 25 was left out
    def wall(i, slot, state=None, number=None, frame=None):
        w, state = Wall.__new__(Wall), state or states[i]
        want = {"program": state[0], "preview": state[1], "mix:2": state[2]} | {str(n): n for n in INPUTS}
        w.slot, w.frame, w.at = slot, i + 7 if frame is None else frame, i + 0.4
        w.source = [(want[name], recorded[i][1] if number is None else number) for name in WALLS[slot]]
        w.tally = ["none" if name == "mix:2" else "red" if want[name] == state[0] else "green" if want[name] == state[1] else "none" for name in WALLS[slot]]
        return w
    orders = [(o[0], o[1], o[2] + 7 if o[2] >= 0 else -1, *o[3:]) for o in orders]
    good = [wall(i, slot) for slot in WALLS for i in range(slot, 600, 2)]
    def expect(what, seen, bad=True, film=recorded, holes=24, starved={}, way="", lacks=0):
        """`lacks`: so many pictures twice or missing in the recording are all that is wrong, which the daemon may have counted."""
        found = compare(orders, seen, film, holes, starved)
        wrong, off = found[0], found[5]
        if lacks:
            return must("self-test: %s are refused for %d pictures of the recording alone" % (what, lacks), not wrong and off == lacks, (wrong[:3], off, found[6]))
        wrong = wrong + found[6]
        must("self-test: %s are called so" % what, all(way in w for w in wrong), wrong[:3])
        must("self-test: %s are %s" % (what, "refused" if bad else "accepted"), bool(wrong) == bad, wrong[:3])
    expect("right walls", good, False)
    expect("walls whose movies stand still", [wall(i, slot, number=100) for slot in WALLS for i in range(600)])
    expect("walls whose movies stand still from the middle on", [wall(i, 1, number=min(recorded[i][1], 400)) for i in range(600)])
    def lame(w, n, by, start=0):
        w.source = [(m, max(k - by, recorded[start][1])) if m == n and w.frame - 7 >= start else (m, k) for m, k in w.source]
        return w
    off = next(n for n in INPUTS if all(n != s[0] for s in states[300:600]))
    stuck = lambda: [lame(wall(i, 1), off, max(0, recorded[i][1] - 400)) for i in range(300, 600)]
    expect("walls on which one movie that is not on air stands still", good + stuck())
    expect("walls on which such a movie waits 5 frames", [lame(wall(i, 1), off, 5, 400) for i in range(300, 600)])
    expect("the same where the daemon says that it was not ready", [lame(wall(i, 1), off, 5, 400) for i in range(300, 600)], False, starved={off: 5})
    expect("walls whose frames the daemon did not leave out", good, True, holes=0)
    expect("walls that show each cut one frame late", [wall(i, 1, states[max(0, i - 1)]) for i in range(600) if i % 25 != 24], way=LATE)
    expect("walls that show each cut one frame early", [wall(i, 1, states[min(599, i + 1)]) for i in range(600) if i % 25 != 23], way=EARLY)
    def flip(w):
        w.tally = w.tally[::-1]
        return w
    def tally(w):
        w.tally = ["red" if t == "green" else "green" if t == "red" else t for t in w.tally] if w.frame - 7 in range(25, 600, 25) else w.tally
        return w
    expect("walls whose tally alone comes one frame late", [tally(wall(i, 1)) for i in range(600)])
    expect("walls with one picture of an older frame", good[:200] + [wall(300, 1, number=recorded[299][1])] + good[200:])
    expect("walls beside a recording that lacks three pictures", good, film=recorded[:310] + recorded[313:], lacks=3)
    late = recorded[:320] + [recorded[319]] * 2 + recorded[322:]
    expect("walls beside a recording with two late pictures", good, film=late, lacks=2)
    must("self-test: beside such a recording a wrong tally is still a fault", compare(orders, good + [flip(wall(500, 1))], late, 24)[0])
    must("self-test: and so is a wall one frame early", compare(orders, good + [wall(499, 1, states[500])], late, 24)[0])
    expect("a Program that was cut by nobody's order", good, True, recorded[:310] + [(6, n) for _, n in recorded[310:]])
    print("PASS self-test of multiview_walls", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        run("the self-test", self_test)
    run("multiview_walls", main)
