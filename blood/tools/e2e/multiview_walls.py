"""The run behind multiview_walls.sh.

Every wall picture names the frame of the show it was drawn on. So each one is held to the orders without a limit in seconds: it
shows at least all that was confirmed before that frame, and nothing that had not been ordered when it arrived. How long a tally
takes to reach the panel is measured and told; it judges nothing, as this script runs beside other work."""
import os, random, statistics, sys, threading, time

sys.path.insert(0, "tools/e2e")
from hostile_wire import version
from schedule_media import checksum
from switcher_kit import Daemon, Session, check, must, new_show, note, qoi, run

SECONDS, CUTS, CLICKS = 180, 25, 60               # goes on until all three are reached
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

    def shows(self, state):
        """What is wrong with this wall if the show is in `state`, or None."""
        program, preview, mix = state
        want = {"program": program, "preview": preview, "mix:2": mix} | {str(n): n for n in INPUTS}
        numbers = {name: s for name, s in zip(WALLS[self.slot], self.source)}
        for name, tally in zip(WALLS[self.slot], self.tally):
            if numbers[name] is None or numbers[name][0] != want[name]:
                return "cell %s shows input %s, not %d" % (name, numbers[name] and numbers[name][0], want[name])
            if numbers[name] != numbers[str(want[name])]:
                return "cell %s shows picture %d of input %d, whose own cell has %d" % (name, numbers[name][1], want[name], numbers[str(want[name])][1])
            right = "none" if name == "mix:2" else "red" if want[name] == program else "green" if want[name] == preview else "none"
            if tally != right:
                return "cell %s (input %d) has tally %s, not %s" % (name, want[name], tally, right)
        return None


class Panel(threading.Thread):
    """Reads both walls in turn, a few times a second each. They are taken apart later, so that this does not hold up the reading."""

    def __init__(self, port):
        super().__init__(daemon=True)
        self.session, self.seen, self.on, self.why = Session(port), [], True, None

    def run(self):
        try:
            while self.on:
                for slot in WALLS:
                    self.seen.append((slot, *self.session.wall(slot, ACROSS, DOWN)))
                    time.sleep(0.15)
        except BaseException as why:
            self.why = why


class Operator:
    def __init__(self, d):
        self.d, self.hand, self.count = d, Session(d.control, "Operator"), 0
        self.state = (1, 2, 4)
        # (state, asked at, frame of the show after the answer, answered at, what)
        self.orders = [(self.state, 0, -1, 0, "the start")]
        self.refused, self.taken = {}, 0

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
        asked = time.monotonic()
        self.d.post("/api/switch/cut")
        program, preview, mix = self.state
        self.done((preview, program, mix), asked, "a cut")

    def other_mix(self, n):
        asked = time.monotonic()
        self.d.order("mixes.configure", mix=2, name="Two", program=str(n))
        self.done((*self.state[:2], n), asked, "mix 2 shows input %d" % n)


def main():
    pick = random.Random(int(os.environ.get("FM_SEED", "11")))
    bundle = new_show("walls", 15, [(n, "In %d" % n, MARK[n], 4000, TONE.get(n, 0)) for n in INPUTS], 1, 2)
    d = Daemon(bundle)
    d.order("mixes.configure", mix=2, name="Two", program="4")
    d.order("multiview.set", slot=1, name="One", columns=4, rows=2, cells=WALLS[1], labels=True, tally=True, clocks=True, meters=sorted(METERS))
    d.order("multiview.set", slot=2, name="Two", columns=4, rows=2, cells=WALLS[2], labels=False, tally=True, clocks=False)
    op, first = Operator(d), Session(d.control)
    end = time.monotonic() + 60
    while Wall(1, *first.wall(1, ACROSS, DOWN)).shows(op.state):
        must("all six movies play", time.monotonic() < end, Wall(1, *first.wall(1, ACROSS, DOWN)).shows(op.state))
    first.close()
    panel = Panel(d.control)
    panel.start()

    end, cuts = time.monotonic() + SECONDS, 0
    while time.monotonic() < end or cuts < CUTS or op.taken < CLICKS:
        must("the panel reads on", panel.is_alive() and time.monotonic() < end + 300, panel.why)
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
    panel.on = False
    panel.join(60)
    must("the panel read both walls to the end", panel.why is None and not panel.is_alive(), panel.why)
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
    judge(orders, [Wall(*picture) for picture in panel.seen], cuts)


def judge(orders, seen, cuts):
    wrong, late, kinds = [], {1: [], 2: []}, {1: set(), 2: set()}
    found, frames = {1: {}, 2: {}}, {1: -1, 2: -1}
    for wall in seen:
        sure = max(i for i, o in enumerate(orders) if o[2] < wall.frame)
        may = max(i for i, o in enumerate(orders) if o[1] < wall.at)
        fits = next((i for i in range(sure, may + 1) if wall.shows(orders[i][0]) is None), None)
        if fits is None:
            wrong.append("wall %d, frame %d, after `%s`: %s" % (wall.slot, wall.frame, orders[sure][4], wall.shows(orders[sure][0])))
            continue
        kinds[wall.slot].add(orders[fits][0])
        found[wall.slot].setdefault(fits, wall.at)
        if wall.frame < frames[wall.slot]:
            wrong.append("wall %d goes back from frame %d to %d" % (wall.slot, frames[wall.slot], wall.frame))
        frames[wall.slot] = wall.frame
    for line in wrong[:8]:
        note("WRONG " + line)
    each = {slot: sum(w.slot == slot for w in seen) for slot in WALLS}
    check("every cell of both walls shows its source and its tally, in the picture of the cut itself", not wrong and min(each.values()) >= 100,
          "%d and %d pictures over %d orders, %d of them cuts; %d wrong" % (each[1], each[2], len(orders) - 1, cuts, len(wrong)))
    for slot, at in found.items():
        for i, order in enumerate(orders):
            if order[4] == "a cut":
                # A picture between the cut and the next order may be missed. The next one then shows a later state.
                first = min((t for k, t in at.items() if k >= i), default=None)
                must("wall %d shows cut %d" % (slot, i), first is not None)
                if i in at:
                    late[slot].append((at[i] - order[1], at[i] - order[3]))
        whole, after = ([x[k] * 1000 for x in late[slot]] for k in (0, 1))
        note("wall %d, tally at the panel after a cut, %d of %d cuts: median %.0f ms, worst %.0f ms from the order; median %.0f ms, worst %.0f ms from its answer. Load %.1f"
             % (slot, len(whole), cuts, statistics.median(whole), max(whole), statistics.median(after), max(after), os.getloadavg()[0]))
    one, two = ([w for w in seen if w.slot == slot] for slot in (1, 2))
    share = {name: sum(name in w.meter for w in one) / len(one) for name in WALLS[1]}
    check("wall 1 has meters on Program and input 2 alone, wall 2 has none", all((share[n] > 0.5) == (n in METERS) and (share[n] == 0 or n in METERS) for n in share) and not any(w.meter for w in two),
          {n: round(s, 2) for n, s in share.items()})
    check("wall 1 has a label in every cell, wall 2 in none", not any(any(w.bare) for w in one) and all(all(w.bare) for w in two))


if __name__ == "__main__":
    run("multiview_walls", main)
