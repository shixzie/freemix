"""The cases of schedule_clock.sh. Each one is a daemon whose wall clock begins at a chosen moment and is moved while it
runs. What counts is which entries went on air and when: exactly those expected, each once, on the frame of its time."""
import json, os, secrets, signal, subprocess, sys, time
from datetime import datetime, timedelta, timezone
from zoneinfo import ZoneInfo

sys.path.insert(0, "tools/e2e")
from schedule_restart import ports

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
FPS, ENTRIES = 30, 9
TOKENS = {"FREEMIX_%s_TOKEN" % n: secrets.token_hex(32) for n in ("OPERATOR", "VIEWER", "ADMIN")}
ZONES = ["Europe/Madrid", "America/New_York", "Australia/Lord_Howe"]  # the last one changes by half an hour
FAILED, RUNNING = [], []


def check(what, ok, more=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, " | %s" % (more,) if more != "" else ""), flush=True)
    if not ok:
        FAILED.append(what)


def moment(text, zone="UTC", fold=0):
    return datetime.fromisoformat(text).replace(tzinfo=ZoneInfo(zone), fold=fold).timestamp()


class Clock:
    """The daemon's wall clock: an offset to this machine's, in a file that libfaketime reads at every look."""

    def __init__(self, path, begin):
        self.path, self.moves = path, []
        self.set(begin - time.time())

    def set(self, offset):
        with open(self.path + ".new", "w") as f:
            f.write("%+.6f\n" % offset)
        os.replace(self.path + ".new", self.path)
        self.moves.append((time.time(), offset))

    def now(self, real=None):
        return (time.time() if real is None else real) + [o for t, o in self.moves if real is None or t <= real or t == self.moves[0][0]][-1]

    def reaches(self, moment, since):
        """When this machine's clock first shows that the daemon's has reached the moment."""
        for i, (at, offset) in enumerate(self.moves):
            end = self.moves[i + 1][0] if i + 1 < len(self.moves) else float("inf")
            real = max(moment - offset, at)
            if real < end and real >= since:
                return real
        return None


class Daemon:
    def __init__(self, name, clock):
        self.clock, self.bundle = clock, "%s/%s.freemix" % (WORK, name)
        self.http, self.control = ports(2)
        if not os.path.exists(self.bundle):
            subprocess.run([BIN + "/freemix-cli", "new", self.bundle], check=True, stdout=subprocess.DEVNULL)
        env = dict(os.environ, **TOKENS, HOME=WORK, TZ="UTC", LD_PRELOAD=os.environ["FAKETIME_LIBRARY"], FAKETIME_TIMESTAMP_FILE=clock.path, FAKETIME_NO_CACHE="1",
                   FAKETIME_DONT_FAKE_MONOTONIC="1", DONT_FAKE_MONOTONIC="1")
        with open(self.bundle + ".log", "a") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", self.bundle, "--sim", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control],
                                      stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        RUNNING.append(self.p)
        end = time.monotonic() + 60
        while self.cli("playlist", "list").returncode:
            if self.p.poll() is not None or time.monotonic() > end:
                print(open(self.bundle + ".log").read()[-2000:])
                raise SystemExit("FAIL the daemon does not start")
            time.sleep(0.05)

    def cli(self, *words):
        return subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *words], capture_output=True, text=True,
                              env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKENS["FREEMIX_ADMIN_TOKEN"]), timeout=30)

    def must(self, *words):
        r = self.cli(*words)
        if r.returncode:
            check(" ".join(words)[:120], False, r.stderr.strip()[:300])

    def end(self):
        self.p.send_signal(signal.SIGKILL)
        self.p.wait()


def watch(d, until, takes, steps, faces):
    """Looks until the daemon's clock says `until`; moves it on the way. takes: take -> (entry, when it began)."""
    looked = 0
    while d.clock.now() < until:
        while steps and d.clock.now() >= steps[0][0]:
            d.clock.set(d.clock.moves[-1][1] + steps.pop(0)[1])
        before = time.time()
        r = d.cli("playlist", "list", "--json")
        middle = (before + time.time()) / 2
        if r.returncode:
            continue
        got = json.loads(r.stdout)
        state = got["playlist"]["state"]
        if isinstance(state, dict) and "Playing" in state:
            p = state["Playing"]
            began = middle - (got["frame"] - p["started_frame"] + (got["playlist"].get("joined_frames") or 0)) / FPS
            takes.setdefault(p.get("take", 0), (p["entry"], []))[1].append(began)
        if before - looked > 0.7 and not (steps and steps[0][0] - d.clock.now() < 0.3):
            looked = before
            r = d.cli("clock", "list", "--json")
            after = time.time()
            for row in json.loads(r.stdout)["clocks"] if r.returncode == 0 else []:
                name = row["definition"]["name"]
                zone = ZONES[int(name.split()[1])]
                # Everything the clock said from just before the question to the answer, also across a step.
                looks = [before - 0.15 + (after - before + 0.2) * i / 20 for i in range(21)]
                said = sorted({datetime.fromtimestamp(d.clock.now(t), ZoneInfo(zone)).strftime("%H:%M:%S") for t in looks})
                faces.append((row["text"] in said, zone, row["text"], said))


def case(name, title, begin, rows, expected, until, steps=(), next_due=None, again=False):
    """rows: (start, entry). expected: (entry, moment it is due), in order."""
    print("--- " + title, flush=True)
    clock = Clock("%s/%s.time" % (WORK, name), begin)
    d = Daemon(name, clock)
    d.must("playlist", "set", "off", *["%d:%d:27000:cut" % (n, 1 + n % 2) for n in range(1, ENTRIES + 1)])
    d.must("playlist", "times", "set", *["%s,entry=%d,id=%d" % (text, entry, i + 1) for i, (text, entry) in enumerate(rows)])
    for i in range(len(ZONES)):
        d.must("clock", "add", "day", "Zone %d" % i, "zone=" + ZONES[i])
    if clock.now() > begin + 8:
        check("the daemon was ready in time", False, clock.now() - begin)
    takes, faces, steps = {}, [], list(steps)
    if again:
        # Killed between the first start and the rest: what has started does not start again.
        watch(d, again, takes, steps, faces)
        d.end()
        d = Daemon(name, clock)
    watch(d, until, takes, steps, faces)
    # The first answers: a daemon that was killed resumes the same take up to a second further back.
    seen = [(entry, sorted(at[:9])[len(at[:9]) // 2]) for _, (entry, at) in sorted(takes.items())]
    if again:
        # A new daemon resumes the same airing, perhaps as another take.
        seen = [s for i, s in enumerate(seen) if i == 0 or s[0] != seen[i - 1][0]]
    since, due = 0, []
    for entry, at in expected:
        real = clock.reaches(at, since)
        due.append((entry, real))
        since = real or since
    text = lambda rows: " ".join("%d@%s" % (e, datetime.fromtimestamp(clock.now(t), timezone.utc).strftime("%dT%H:%M:%S.%f")[:-4] if t else "never") for e, t in rows)
    check("these entries went on air, each once and in this order", [e for e, _ in seen] == [e for e, _ in due], text(seen) + (" instead of " + text(due) if [e for e, _ in seen] != [e for e, _ in due] else " UTC"))
    if [e for e, _ in seen] == [e for e, _ in due]:
        off = [a[1] - b[1] for a, b in zip(seen, due)]
        check("each at its time, within three frames", all(-0.05 <= o <= 0.1 for o in off), " ".join("%+.3f" % o for o in off) + " s")
    wrong = [f for f in faces if not f[0]]
    check("the clocks of %d zones showed the local time all the while" % len(ZONES), len(faces) > 20 and not wrong, "%d looks%s" % (len(faces), "" if not wrong else ", wrong: %s" % wrong[:4]))
    if next_due:
        got = json.loads(d.cli("playlist", "list", "--json").stdout)["playlist"]["times"]["next"]["utc_ms"] / 1000
        check("the next start is where it belongs", got == next_due, "%s UTC" % datetime.fromtimestamp(got, timezone.utc).isoformat()[:19])
    d.end()


MADRID = "Europe/Madrid"
try:
    begin = moment("2026-10-25T00:59:50")
    case("autumn", "the hour from 02:00 to 03:00 comes twice in Madrid", begin,
         [("02:59:56,Europe/Madrid", 2), ("02:00:05,Europe/Madrid", 3), ("03:00:05,Europe/Madrid", 4), ("2026-10-25T01:00:09,UTC", 5)],
         [(2, moment("2026-10-25T02:59:56", MADRID)), (5, moment("2026-10-25T01:00:09")), (4, moment("2026-10-25T03:00:05", MADRID))],
         moment("2026-10-25T02:00:10"), steps=[(moment("2026-10-25T01:00:14"), 3576)], next_due=moment("2026-10-26T02:00:05", MADRID), again=moment("2026-10-25T01:00:01"))
    begin = moment("2027-03-28T00:59:50")
    case("spring", "the hour from 02:00 to 03:00 does not come in Madrid", begin,
         [("01:59:56,Europe/Madrid", 2), ("02:00:04,Europe/Madrid", 3), ("03:00:09,Europe/Madrid", 4), ("02:30:00,Europe/Madrid", 5)],
         [(2, moment("2027-03-28T00:59:56")), (3, moment("2027-03-28T01:00:04")), (4, moment("2027-03-28T01:00:09")), (5, moment("2027-03-28T01:30:00"))],
         moment("2027-03-28T01:30:05"), steps=[(moment("2027-03-28T01:00:14"), 1781)], next_due=moment("2027-03-29T01:59:56", MADRID))
    begin = moment("2026-12-31T23:59:50")
    case("year", "midnight, a month's end and a year's end, in two zones and on a weekday", begin,
         [("2026-12-31T23:59:56,UTC", 2), ("2027-01-01T00:00:00,UTC", 3), ("00:00:04,UTC", 4), ("00:00:08,UTC,fri", 5), ("00:00:10,UTC,thu", 6), ("2027-01-01T01:00:12,Europe/Madrid", 7)],
         [(2, begin + 6), (3, begin + 10), (4, begin + 14), (5, begin + 18), (7, begin + 22)], begin + 26, next_due=moment("2027-01-02T00:00:04"))
    begin = moment("2028-02-28T23:59:50")
    case("february", "the 29th of February and the day after it", begin,
         [("2028-02-29T00:00:00,UTC", 2), ("2028-03-01T00:00:00,UTC", 3), ("00:00:04,UTC", 4)],
         [(2, begin + 10), (4, begin + 14), (3, begin + 86410), (4, begin + 86414)], begin + 86418, steps=[(begin + 17, 86400 - 13)], next_due=moment("2028-03-02T00:00:04"))
    begin = moment("2027-06-15T11:00:00")
    case("ntp", "the clock is set two seconds back before a start, two seconds on just before one, and two back just after one", begin,
         [("11:00:12,UTC", 2), ("11:00:22,UTC", 3), ("11:00:34,UTC", 4)],
         [(2, begin + 12), (3, begin + 22), (4, begin + 34)], begin + 40, steps=[(begin + 9, -2), (begin + 21, 2), (begin + 35, -2)], next_due=moment("2027-06-16T11:00:12"))
    begin = moment("2026-12-31T23:59:50")
    case("leap", "a leap second: 23:59:59 comes twice, as Linux counts it", begin,
         [("2026-12-31T23:59:59,UTC", 2), ("2027-01-01T00:00:00,UTC", 3)],
         [(2, begin + 9), (3, begin + 10)], begin + 16, steps=[(begin + 9.95, -1)])
finally:
    for p in RUNNING:
        if p.poll() is None:
            p.kill()
print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)) if FAILED else "PASS schedule_clock")
sys.exit(bool(FAILED))
