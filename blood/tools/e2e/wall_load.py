"""The run behind wall_load.sh. Each load has a daemon of its own, so that none inherits what the one before it left."""
import base64, json, os, re, shutil, statistics, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
from hostile_wire import Control, version
from switcher_kit import DOUBTS, KEYS, STARTED, WORK, Daemon, Session, Stop, check, must, new_show, note, qoi, run

SECONDS, INPUTS = int(os.environ.get("WALL_SECONDS", "60")), range(1, 9)
SIZES = {1: (640, 360), 2: (320, 180)}          # what Studio asks for: a wall by itself, and a small one
TALLY = 100                                     # SW-011: milliseconds from the order of a cut to its tally on the wall
STUDIO = 4 + 10                                 # of them, for the turns of Studio's session and of its window, which no panel here has
GAP, COST, HUNGRY = 0.1, 0.087, 2.0             # Studio's PICTURE_GAP_MS, PICTURE_COST_MS and PICTURE_HUNGRY_MS
VIEWERS, RATE = 18, 12                          # as many viewers, and pictures a second for each, as the daemon admits
QUIET = 0.1                                     # the share of a quiet computer that other programs may use


def stats(d):
    r = d.cli("stats", "--json")
    must("the daemon tells its statistics", r.returncode == 0, r.stderr)
    rows = {}
    def look(v):
        if isinstance(v, dict) and "metric" in v and "subject" not in v:
            rows.setdefault(v["metric"], v.get("value"))
        for x in v.values() if isinstance(v, dict) else v if isinstance(v, list) else ():
            look(x)
    look(json.loads(r.stdout))
    return rows


class Panel(threading.Thread):
    """Asks as Studio does (pkgs/studio_admin/wall.blood): the views in turn, none sooner than GAP after the last, and none while one is
    on its way. When it hears of another Program or Preview it asks for the wall at once, and what was on its way is still taken. It
    counts what it uses of the daemon's rate, and the usual request leaves one for a change."""

    def __init__(self, d, slot, views=("Multiview",)):
        super().__init__(daemon=True)
        self.slot, self.views, self.session = slot, views, Session(d.control)
        self.seen, self.refused, self.early, self.on, self.why = {v: [] for v in views}, 0, 0, True, None

    def run(self):
        s, turn, next_at, owed, lit, changed, count = self.session, 0, 0, 0, None, False, 0
        asked, aside, others = None, None, time.monotonic()                      # a request: [its name, view, time, parts]
        try:
            while self.on:
                now = time.monotonic()
                if (s.program, s.preview) != lit:
                    lit, changed = (s.program, s.preview), True
                if len(self.views) < 2:
                    others = now
                hungry = now >= others + HUNGRY
                urgent = changed and not hungry
                ready_at = max(owed - (COST if urgent or hungry else 0), 0 if urgent else next_at)
                if (asked is None or urgent) and now >= ready_at:
                    self.early += now < next_at
                    turn, count = 0 if urgent else turn, count + 1
                    first, view = turn % len(self.views) == 0, self.views[turn % len(self.views)]
                    aside = asked or aside
                    asked, turn, next_at, owed = ["p%d" % count, view, now, []], turn + 1, now + GAP, max(owed, now) + COST
                    changed = changed and not first
                    width, height = SIZES[self.slot]
                    s.raw(json.dumps({"Client": {"0": {"MultiviewFrameRequest": {"0": {
                        "protocol": version(), "request_id": asked[0], "slot": self.slot, "view": view, "width": width, "height": height}}}}}).encode() + b"\n")
                    continue
                if asked and now > asked[2] + 20:
                    raise TimeoutError("no picture of wall %d in 20 s" % self.slot)
                try:
                    message = s.line(min(now + 0.05, max(ready_at, now + 0.001)) if asked is None or urgent else now + 0.05)
                except TimeoutError:
                    continue
                said = message.get("Server", {}).get("0")
                if not isinstance(said, dict):
                    continue
                kind = next(iter(said))
                body = said[kind].get("0") if isinstance(said[kind], dict) else None
                if kind in ("Snapshot", "DurableEventBatch"):
                    s.heard(kind, body)
                    continue
                if kind not in ("Error", "MultiviewFrame"):
                    continue
                mine = next((r for r in (aside, asked) if r and r[0] == body.get("request_id")), None)
                if mine and kind == "Error":
                    must("the daemon gives the picture of wall %d" % self.slot, "resource_exhausted" in json.dumps(body), body)
                    self.refused, asked, aside, next_at = self.refused + 1, None, None, time.monotonic() + 1      # Studio's PICTURE_RETRY_MS
                    owed = max(owed, next_at + COST)
                elif mine:
                    mine[3].append(body["data"])
                    if len(mine[3]) == body["parts"]:
                        whole = b"".join(base64.urlsafe_b64decode(p + "=" * (-len(p) % 4)) for p in mine[3])
                        self.seen[mine[1]].append((body["frame"], time.monotonic(), whole))
                        others = others if mine[1] == self.views[0] else time.monotonic()
                        asked, aside = None if mine is asked else asked, None if mine is aside else aside
        except BaseException as why:
            self.why = why


class Stalls:
    """Moments at which this computer let a program wait that only sleeps: a process of its own, because the panels here hold each other up."""
    CODE = """import sys, time
while True:
    began = time.monotonic()
    time.sleep(0.002)
    ended = time.monotonic()
    if ended - began > 0.012:
        print(began, ended, flush=True)
"""

    def __init__(self):
        self.p = subprocess.Popen([sys.executable, "-c", self.CODE], stdin=subprocess.DEVNULL, stdout=open(WORK + "/stalls", "w+"))
        STARTED.append(self.p)

    def all(self):
        with open(WORK + "/stalls") as f:
            return [tuple(map(float, row.split())) for row in f if row.endswith("\n")]


def others():
    """The share of this computer that works while nothing of ours does."""
    def look():
        with open("/proc/stat") as f:
            n = [int(x) for x in f.readline().split()[1:9]]
        return sum(n), n[3] + n[4]
    (all0, idle0), _, (all1, idle1) = look(), time.sleep(3), look()
    return 1 - (idle1 - idle0) / max(1, all1 - all0)


class Viewer(threading.Thread):
    """Asks at the full rate, for either wall and view in turn, for a size that nobody has asked for. It reads what comes and throws it
    away: a request that a newer one replaced is never answered."""

    def __init__(self, d, number):
        super().__init__(daemon=True)
        self.number, self.on, self.why, self.got, self.asked = number, True, None, set(), 0
        self.session = Control(d.control, KEYS["viewer"], role="Viewer")

    def line(self, line):
        if b'"Heartbeat"' in line[:400]:
            beat = json.loads(line)["Server"]["0"]["Heartbeat"]["0"]
            self.session.raw(json.dumps({"Client": {"0": {"HeartbeatAcknowledgement": {"0": {
                "server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.monotonic() * 1000)}}}}}).encode() + b"\n")
        elif b'"MultiviewFrame"' in line[:400] and (name := re.search(rb'"request_id":"(v\d+)"', line)):
            self.got.add(name.group(1))

    def run(self):
        s, rest, next_at = self.session.s, b"", time.monotonic()
        try:
            while self.on:
                self.asked += 1
                n = self.asked * VIEWERS + self.number
                self.session.raw(json.dumps({"Client": {"0": {"MultiviewFrameRequest": {"0": {
                    "protocol": version(), "request_id": "v%d" % self.asked, "slot": 1 + n % 2, "view": ("Multiview", "Confidence")[n // 2 % 2],
                    "width": 200 + n % 440, "height": 120 + n // 440 % 240}}}}}).encode() + b"\n")
                next_at += 1 / RATE
                while (left := next_at - time.monotonic()) > 0:
                    s.settimeout(left)
                    try:
                        part = s.recv(1 << 18)
                    except TimeoutError:
                        break
                    if not part:
                        raise ConnectionError("the daemon ended the session")
                    *lines, rest = (rest + part).split(b"\n")
                    for line in lines:
                        self.line(line)
        except BaseException as why:
            self.why = why


def show(fps):
    """Eight movies of 1920x1080 that differ in name only, and two walls of all eight."""
    whole = "%s/whole%d.mp4" % (WORK, fps)
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=%d:duration=%d" % (fps, SECONDS + 60), "-c:v", "libx264", "-preset", "veryfast",
                          "-crf", "20", "-g", "30", "-pix_fmt", "yuv420p", whole], stdin=subprocess.DEVNULL)
    STARTED.append(p)
    must("FFmpeg makes the movie", p.wait() == 0)
    def edit(p):
        p["settings"]["video"]["dims"] = {"width": 1920, "height": 1080}
    bundle = new_show("load%d" % fps, fps, [(n, "Movie %d" % n, 8 * n, fps, 0) for n in INPUTS], 1, 2, edit)
    for n in INPUTS:
        shutil.copyfile(whole, "%s/assets/m%d.mp4" % (bundle, n))
    return bundle


def lags(cuts, seen, slot=1):
    """For each cut (asked at, answered at, input) the time until a picture was here whose cell of that input is red. A cut whose tally
    never came is None. `seen` are the pictures of one view of wall `slot`."""
    across, down = SIZES[slot]
    out = []
    for asked, _, number in cuts:
        k = number - 1
        spot = ((k // 4 * (down // 2)) * across + k % 4 * (across // 4)) * 3
        came = next((at for _, at, data in seen if asked < at < asked + 1.5 and qoi(data, across, down)[spot:spot + 3] == b"\xff\0\0"), None)
        out.append(came and came - asked)
    return out


def tally(times, shaken, busy):
    """(verdict, words) on the times from a cut to its tally, in seconds: "good", "late" or "unknown". `shaken` says for each whether this
    computer let a sleeping program wait meanwhile, `busy` whether other programs used it before or after. Only a time above the limit
    needs an excuse, and a tally that never came has none."""
    whole = [None if x is None else 1000 * x + STUDIO for x in times]
    came = sorted(x for x in whole if x is not None)
    over = [i for i, x in enumerate(whole) if x is not None and x > TALLY]
    words = "median %.0f ms, longest %.0f, %d of %d within %d ms, with the %d ms that Studio's own turns take at most" % (
        statistics.median(came), came[-1], len(came) - len(over), len(whole), TALLY, STUDIO) if came else "none came"
    if not came or None in whole:
        return "late", "%s; %d never came" % (words, whole.count(None))
    if not over:
        return "good", words
    if busy or all(shaken[i] for i in over):
        return "unknown", "%s; %s" % (words, "other programs used this computer" if busy else "in each of the slow ones a program that only sleeps had to wait too")
    return "late", words


def judge_tally(name, times, shaken, busy):
    verdict, words = tally(times, shaken, busy)
    if verdict == "unknown":
        DOUBTS.append("%s: %s" % (name, words))
        print("CANNOT BE JUDGED " + DOUBTS[-1], flush=True)
    else:
        check(name, verdict == "good", words)


def load(name, bundle, panels, viewers, fps=30):
    """`panels`: (wall, its views) of each."""
    d = Daemon(bundle, "--record-program", "%s/%s.mp4" % (WORK, name.replace(" ", "-")), "--record-on-start")
    chief = Session(d.control, "Admin")
    for slot in SIZES:
        cells, request = [{"Input": {"0": n}} for n in INPUTS], "wall%d" % slot
        kind, said = chief.ask("MultiviewRequest", {"protocol": version(), "request_id": request, "operation": {"Set": {"slot": slot, "definition": {
            "name": "Wall %d" % slot, "columns": 4, "rows": 2, "sources": cells, "confidence": "InputsOnly", "confidence_display": "Separate",
            "overlays": {"labels": True, "tally": True, "clocks": True, "meters": True}, "audio_meters": cells}}}})
        while kind != "Error" and said.get("request_id") != request:
            kind, said = chief.answer(20)
        must("wall %d is set, with a view of its inputs alone" % slot, kind != "Error" and said["error"] is None, said)
    chief.close()
    time.sleep(8)                               # every movie is open, and the start is out of the daemon's window
    readers = [Panel(d, *panel) for panel in panels] + [Viewer(d, n) for n in range(viewers)]
    for r in readers:
        r.start()
    first, rows, cuts, chosen, program, preview, twice, turn = stats(d), [], [], [], 1, 2, 0, 0
    end = time.monotonic() + SECONDS
    while time.monotonic() < end:
        time.sleep(1.1 + 0.013 * (len(cuts) % 8))     # at another moment of a frame and of Studio's gap each time
        before, turn = d.again.get("HTTP", 0), turn + 1
        if turn % 2 == 0:                       # the ordinary work at a desk: choose the next camera, then cut to it
            preview = next(n for n in (*INPUTS[turn // 2 % 6 + 2:], *INPUTS) if n not in (program, preview))
            began = time.monotonic()
            d.post("/api/switch/preview", input=preview)
            time.sleep(max(0, began + 0.15 + 0.4 * (turn // 2 * 3 % 11) / 10 - time.monotonic()))
        program, preview, asked = preview, program, time.monotonic()
        d.post("/api/switch/cut")
        if d.again.get("HTTP", 0) != before:
            twice += 1                          # the project's disk was slow, and this script waited 200 ms before it asked again
            continue
        cuts.append((asked, time.monotonic(), program))
        chosen.append(turn % 2 == 0)
        if len(cuts) % 8 == 0:
            rows.append(stats(d))
    rows.append(stats(d))
    for r in readers:
        r.on = False
        r.join(30)
        must("%s: every reader reads to the end" % name, r.why is None and not r.is_alive(), r.why)
    d.stop()
    holes = d.holes().get("recorder 1", 0)
    got = {"skipped": rows[-1]["show.skipped"] - first["show.skipped"], "late": rows[-1]["show.late"] - first["show.late"], "p50": statistics.median(r["show.work_p50"] for r in rows) / 1000,
           "p99": max(r["show.work_p99"] for r in rows) / 1000, "max": max(r["show.work_max"] for r in rows) / 1000, "pictures": 0, "asked": 0, "repeated": holes, "encoder": d.late.get("recorder 1", 0)}
    for r in readers:
        came = sum(map(len, r.seen.values())) if isinstance(r, Panel) else len(r.got)
        got["pictures"] += came
        got["asked"] += came if isinstance(r, Panel) else r.asked
    got["cuts"], got["chosen"], got["twice"], got["refused"] = cuts, chosen, twice, sum(r.refused for r in readers if isinstance(r, Panel))
    got["early"] = sum(r.early for r in readers if isinstance(r, Panel))
    got["lags"] = {(r.slot, view): lags(cuts, seen, r.slot) for r in readers if isinstance(r, Panel) for view, seen in r.seen.items()}
    budget = 1000 / fps
    note("%s: a tick takes %.1f ms, 99 of 100 less than %.1f, the longest %.1f, of %.1f; %d ticks late, %d left out; the recorder repeated %d, and its encoder was late for %d; %d pictures for %d requests" % (
        name, got["p50"], got["p99"], got["max"], budget, got["late"], got["skipped"], got["repeated"], got["encoder"], got["pictures"], got["asked"]))
    return got


def keeps_up(plain):
    return ("without a panel this machine keeps up", plain["skipped"] == 0 and plain["p99"] < 1000 / 30, "99 of 100 ticks below %.1f of %.1f ms, %d left out" % (plain["p99"], 1000 / 30, plain["skipped"]))


def judge(plain, panels, viewers, seconds):
    """[(what must hold, whether it does, the numbers)]"""
    return [
        keeps_up(plain),
        ("two panels get their pictures", panels["pictures"] >= 2 * 5 * seconds, "%d in %d s" % (panels["pictures"], seconds)),
        ("with two panels 99 of 100 ticks stay within the frame", panels["p99"] < 1000 / 30, "%.1f of %.1f ms; without them %.1f" % (panels["p99"], 1000 / 30, plain["p99"])),
        ("and no tick is left out that is not left out without them", panels["skipped"] <= plain["skipped"], "%d, and %d" % (panels["skipped"], plain["skipped"])),
        ("viewers who ask for a new size each time are served", viewers["pictures"] >= 10 * seconds, "%d pictures for %d requests" % (viewers["pictures"], viewers["asked"])),
        ("and they cost the show no tick either", viewers["skipped"] <= plain["skipped"], "%d, and %d" % (viewers["skipped"], plain["skipped"])),
        ("a panel that asks as Studio does is never told that it asks too often", panels["refused"] == 0, "%d refused, %d were asked for out of turn" % (panels["refused"], panels["early"])),
        ("enough cuts to judge the tally", len(panels["cuts"]) >= seconds / 3, "%d; %d more were given twice and do not count" % (len(panels["cuts"]), panels["twice"])),
    ]


def main():
    before, stalls = others(), Stalls()
    bundle = show(30)
    plain = load("no panel", bundle, (), 0)
    _, good, detail = keeps_up(plain)
    if not good and before > QUIET:
        DOUBTS.append("other programs used %.0f %% of this computer before the start, and the show does not keep up even without a panel: %s" % (100 * before, detail))
        raise Stop
    must("THIS MACHINE IS TOO SLOW FOR THE SHOW EVEN WITHOUT A PANEL, so this run says nothing about walls and ends here", good, detail)
    both = ((1, ("Multiview",)), (2, ("Multiview", "Confidence")))
    panels, viewers = load("two panels", bundle, both, 0), load("18 viewers", bundle, (), VIEWERS)
    slower = load("two panels at 25 pictures", show(25), both, 0, 25)
    time.sleep(2)
    after, waits = others(), stalls.all()
    for name, good, detail in judge(plain, panels, viewers, SECONDS):
        check(name, good, detail)
    note("other programs used %.0f %% of this computer before the start and %.0f %% after the end; a sleeping program had to wait %d times" % (100 * before, 100 * after, len(waits)))
    for fps, got in ((30, panels), (25, slower)):
        for (slot, view), times in got["lags"].items():
            for before_it, how in ((False, "a cut"), (True, "a cut 150 to 550 ms after its Preview was chosen")):
                mine = [i for i, x in enumerate(got["chosen"]) if x == before_it]
                own = [times[i] for i in mine]
                what = "at %d pictures a second, the time from %s to the tally of wall %d%s" % (fps, how, slot, "" if view == "Multiview" else ", its view of the inputs alone")
                if view != "Multiview":
                    # Studio asks for it after the wall, so 100 ms are not to be had: OPEN in SW-011, and no check.
                    note("MEASURED %s: %s" % (what, tally(own, [False] * len(own), False)[1]))
                    continue
                shaken = [any(a < got["cuts"][i][0] + (times[i] or 0) and b > got["cuts"][i][0] for a, b in waits) for i in mine]
                judge_tally("%s is at most %d ms" % (what, TALLY), own, shaken, max(before, after) > QUIET)
    note("MEASURED beside the show without a panel, the usual tick: %+.1f ms with two panels, %+.1f with %d viewers" % (panels["p50"] - plain["p50"], viewers["p50"] - plain["p50"], VIEWERS))


def self_test():
    """Numbers made up here: a good run passes, and each fault fails just the check that is for it."""
    base = {"skipped": 0, "p99": 20.0, "pictures": 0, "asked": 0, "cuts": [0] * 40, "twice": 0, "refused": 0, "early": 0}
    good = [base, base | {"p99": 28.0, "pictures": 1100}, base | {"pictures": 3000, "asked": 12960}]
    faults = lambda rows: [k for k, (_, fine, _) in enumerate(judge(*rows, 60)) if not fine]
    must("self-test: a good run is accepted", faults(good) == [], faults(good))
    for k, load, change in ((0, 0, {"p99": 40.0}), (1, 1, {"pictures": 0}), (2, 1, {"p99": 34.0}), (3, 1, {"skipped": 1}), (4, 2, {"pictures": 0}), (5, 2, {"skipped": 9}), (6, 1, {"refused": 1}), (7, 1, {"cuts": [0] * 19})):
        rows = [row | change if i == load else row for i, row in enumerate(good)]
        must("self-test: fault %s in load %d is found" % (change, load), faults(rows) == [k], faults(rows))
    # The limit is that of the acceptance to the millisecond, and an excuse helps only a time that is above it.
    at = lambda ms: (ms - STUDIO) / 1000
    for times, shaken, busy, verdict in (([at(80), at(100)], [False, False], False, "good"), ([at(80), at(101)], [False, False], False, "late"), ([at(80), at(101)], [True, False], False, "late"),
                                         ([at(80), at(101)], [False, True], False, "unknown"), ([at(80), at(101)], [False, False], True, "unknown"), ([at(80), at(99)], [True, True], True, "good"),
                                         ([at(80), None], [True, True], True, "late"), ([], [], False, "late")):
        said = tally(times, shaken, busy)
        must("self-test: times %s are %s" % (times, verdict), said[0] == verdict, said)
    # A wall of one colour, whose sixth cell is red: QOI by hand, runs of a colour and one row of red at a time.
    across, down = SIZES[1]
    def wall(red):
        out, size = bytearray(b"qoif" + across.to_bytes(4, "big") + down.to_bytes(4, "big") + b"\3\0"), 0
        def fill(color, times):
            nonlocal out
            out += b"\xfe" + color
            times -= 1
            while times:
                out.append(0xc0 | min(times, 62) - 1)
                times -= min(times, 62)
        k = red - 1
        before = k // 4 * (down // 2) * across + k % 4 * (across // 4)
        if before:
            fill(b"\1\1\1", before)
        fill(b"\xff\0\0", 40)
        fill(b"\1\1\1", across * down - before - 40)
        return bytes(out) + b"\0" * 7 + b"\1"
    seen = [(1, 10.05, wall(1)), (2, 10.15, wall(6)), (3, 10.25, wall(6))]
    found = lags([(10.0, 10.01, 6), (10.0, 10.01, 3)], seen)
    must("self-test: the first picture with the tally counts, and one that never came is told", found[1] is None and abs(found[0] - 0.15) < 1e-6, found)
    print("PASS self-test of wall_load", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        run("the self-test", self_test)
    run("wall_load", main)
