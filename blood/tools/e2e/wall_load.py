"""The run behind wall_load.sh. Each load has a daemon of its own, so that none inherits what the one before it left."""
import json, os, re, shutil, statistics, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
from hostile_wire import Control, version
from switcher_kit import KEYS, STARTED, WORK, Daemon, Session, check, must, new_show, note, qoi, run

FPS, SECONDS, INPUTS = 30, int(os.environ.get("WALL_SECONDS", "60")), range(1, 9)
BUDGET = 1000 / FPS
SIZES = {1: (640, 360), 2: (320, 180)}          # what Studio asks for: a wall by itself, and a small one
TALLY = 0.2                                     # Studio's gap, two frames and the way there: 180 ms at worst. The 100 ms of SW-011 stay a target
GAP, VIEWERS, RATE = 0.1, 18, 12                # Studio's PICTURE_GAP_MS; as many viewers, and pictures a second for each, as the daemon admits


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
    """Asks as Studio does: one request at a time, and none sooner than GAP after the last."""

    def __init__(self, d, slot):
        super().__init__(daemon=True)
        self.slot, self.session, self.seen, self.on, self.why = slot, Session(d.control), [], True, None

    def run(self):
        try:
            while self.on:
                asked = time.monotonic()
                self.seen.append(self.session.wall(self.slot, *SIZES[self.slot]))
                time.sleep(max(0, asked + GAP - time.monotonic()))
        except BaseException as why:
            self.why = why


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


def show():
    """Eight movies of 1920x1080 that differ in name only, and two walls of all eight."""
    whole = WORK + "/whole.mp4"
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=1920x1080:rate=%d:duration=%d" % (FPS, SECONDS + 60), "-c:v", "libx264", "-preset", "veryfast",
                          "-crf", "20", "-g", "30", "-pix_fmt", "yuv420p", whole], stdin=subprocess.DEVNULL)
    STARTED.append(p)
    must("FFmpeg makes the movie", p.wait() == 0)
    def edit(p):
        p["settings"]["video"]["dims"] = {"width": 1920, "height": 1080}
    bundle = new_show("load", FPS, [(n, "Movie %d" % n, 8 * n, FPS, 0) for n in INPUTS], 1, 2, edit)
    for n in INPUTS:
        shutil.copyfile(whole, "%s/assets/m%d.mp4" % (bundle, n))
    return bundle


def lags(cuts, seen):
    """For each cut (asked at, answered at, input) the time until a picture was here whose cell of that input is red. A cut whose tally
    never came is None. `seen` are the pictures of wall 1."""
    across, down = SIZES[1]
    out = []
    for asked, _, number in cuts:
        k = number - 1
        spot = ((k // 4 * (down // 2)) * across + k % 4 * (across // 4)) * 3
        came = next((at for _, at, data in seen if asked < at < asked + 1.5 and qoi(data, across, down)[spot:spot + 3] == b"\xff\0\0"), None)
        out.append(came and came - asked)
    return out


def load(name, bundle, panels, viewers):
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
    readers = [Panel(d, slot) for slot in panels] + [Viewer(d, n) for n in range(viewers)]
    for r in readers:
        r.start()
    first, rows, cuts, program, before = stats(d), [], [], 1, d.again.get("HTTP", 0)
    end = time.monotonic() + SECONDS
    while time.monotonic() < end:
        time.sleep(1.9 + 0.013 * (len(cuts) % 8))     # at another moment of a frame and of Studio's gap each time
        program, asked = 3 - program, time.monotonic()
        d.post("/api/switch/cut")
        cuts.append((asked, time.monotonic(), program))
        if len(cuts) % 4 == 0:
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
        got["pictures"] += len(r.seen) if isinstance(r, Panel) else len(r.got)
        got["asked"] += len(r.seen) if isinstance(r, Panel) else r.asked
    got["lags"] = lags(cuts, readers[0].seen) if panels else []
    # Two waits of this script lie in that time: 200 ms before an order is given again, 100 ms before a panel that asked too often asks again.
    got["waits"] = (d.again.get("HTTP", 0) - before, readers[0].session.count - len(readers[0].seen) if panels else 0)
    note("%s: a tick takes %.1f ms, 99 of 100 less than %.1f, the longest %.1f, of %.1f; %d ticks late, %d left out; the recorder repeated %d, and its encoder was late for %d; %d pictures for %d requests" % (
        name, got["p50"], got["p99"], got["max"], BUDGET, got["late"], got["skipped"], got["repeated"], got["encoder"], got["pictures"], got["asked"]))
    return got


def keeps_up(plain):
    return ("without a panel this machine keeps up", plain["skipped"] == 0 and plain["p99"] < BUDGET, "99 of 100 ticks below %.1f of %.1f ms, %d left out" % (plain["p99"], BUDGET, plain["skipped"]))


def judge(plain, panels, viewers, seconds):
    """[(what must hold, whether it does, the numbers)]"""
    came = [x for x in panels["lags"] if x is not None]
    return [
        keeps_up(plain),
        ("two panels get their pictures", panels["pictures"] >= 2 * 5 * seconds, "%d in %d s" % (panels["pictures"], seconds)),
        ("with two panels 99 of 100 ticks stay within the frame", panels["p99"] < BUDGET, "%.1f of %.1f ms; without them %.1f" % (panels["p99"], BUDGET, plain["p99"])),
        ("and no tick is left out that is not left out without them", panels["skipped"] <= plain["skipped"], "%d, and %d" % (panels["skipped"], plain["skipped"])),
        ("viewers who ask for a new size each time are served", viewers["pictures"] >= 10 * seconds, "%d pictures for %d requests" % (viewers["pictures"], viewers["asked"])),
        ("and they cost the show no tick either", viewers["skipped"] <= plain["skipped"], "%d, and %d" % (viewers["skipped"], plain["skipped"])),
        ("each cut comes to the tally of the panel", len(came) == len(panels["lags"]) > 0, "%d of %d" % (len(came), len(panels["lags"]))),
        ("and within %d ms" % (1000 * TALLY), max(came, default=0) <= TALLY, "the longest took %.0f ms; in it may be waits of this script, which gave %d cuts again after 200 ms and asked for %d pictures again after 100" % (
            1000 * max(came, default=0), *panels["waits"])),
    ]


def main():
    bundle = show()
    plain = load("no panel", bundle, (), 0)
    _, good, detail = keeps_up(plain)
    must("THIS MACHINE IS TOO SLOW FOR THE SHOW EVEN WITHOUT A PANEL, so this run says nothing about walls and ends here", good, detail)
    panels, viewers = load("two panels", bundle, (1, 2), 0), load("18 viewers", bundle, (), VIEWERS)
    for name, good, detail in judge(plain, panels, viewers, SECONDS):
        check(name, good, detail)
    came = sorted(1000 * x for x in panels["lags"] if x is not None)
    if came:
        # 100 ms are no check: Studio asks every 100 ms, so drawing faster cannot give them to every cut.
        note("MEASURED from the order of a cut to the picture with its tally: median %.0f ms, longest %.0f, %d of %d within 100 ms" % (statistics.median(came), came[-1], sum(x <= 100 for x in came), len(came)))
    note("MEASURED beside the show without a panel, the usual tick: %+.1f ms with two panels, %+.1f with %d viewers" % (panels["p50"] - plain["p50"], viewers["p50"] - plain["p50"], VIEWERS))


def self_test():
    """Numbers made up here: a good run passes, and each fault fails just the check that is for it."""
    base = {"skipped": 0, "p99": 20.0, "pictures": 0, "asked": 0, "lags": [], "waits": (0, 0)}
    good = [base, base | {"p99": 28.0, "pictures": 1100, "lags": [0.08] * 20}, base | {"pictures": 3000, "asked": 12960}]
    faults = lambda rows: [k for k, (_, fine, _) in enumerate(judge(*rows, 60)) if not fine]
    must("self-test: a good run is accepted", faults(good) == [], faults(good))
    for k, load, change in ((0, 0, {"p99": 40.0}), (1, 1, {"pictures": 0}), (2, 1, {"p99": 34.0}), (3, 1, {"skipped": 1}), (4, 2, {"pictures": 0}), (5, 2, {"skipped": 9}), (6, 1, {"lags": [0.08, None]}), (6, 1, {"lags": []}), (7, 1, {"lags": [0.08, 0.21]})):
        rows = [row | change if i == load else row for i, row in enumerate(good)]
        must("self-test: fault %s in load %d is found" % (change, load), faults(rows) == [k], faults(rows))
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
