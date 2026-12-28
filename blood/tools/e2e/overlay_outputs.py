"""The run behind overlay_outputs.sh.

Below every overlay runs a numbered movie, so each recorded picture says which background and which moment it is. Each channel has
a place of its own in the picture, and its first source and its queued one have greys of their own.

  slot  output shows         overlays                      sound                  kept by
  1     Program              all                           Master                 recorder 1
  2     input 2              routed: 2, 5, 7, 8, then 3    follows the picture    recorder 2
  3     mix 2 (input 3)      channels 1 and 3              follows the picture    stream over RTMP
  4     output 1, Program,   none of its own               bus 2, 12 dB lower     stream over RTMP
        output 2, mix 2

output_routes.sh holds four outputs to one another frame by frame for as long as wanted, with one overlay that never changes.
Here the overlays change all the while, and the question is which of them an output may show."""
import array, functools, json, math, operator, statistics, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
import stream_lab as lab
from schedule_media import H, W, picture
from switcher_kit import WORK, Daemon, check, code, luma, must, new_show, note, png, run

FPS, LENGTH, LONG = 15, 3000, 6                 # an overlay's transition takes LONG show frames
# input: (mark, tone in Hz). 4 is the movie in overlay channel 8, 5 the second input that Program cuts to.
MOVIES = {1: (8, 400), 2: (14, 700), 3: (20, 1100), 4: (32, 1700), 5: (26, 2600)}
GREY = {mark: 64 + 3 * mark for mark, _ in MOVIES.values()}
CHANNELS = range(1, 9)
EFFECT = {1: "cut", 2: "fade", 3: "vertical_wipe", 4: "slide", 5: "zoom", 6: "wipe", 7: "fade", 8: "merge"}
FIRST = {n: 20 + n for n in range(1, 7)} | {7: 11, 8: 4}
QUEUED = {n: 30 + n for n in range(1, 7)} | {7: 12, 8: 38}
MIX_KEYS = {1: 41, 2: 42}                       # what mix 2 has on its own channels 1 and 2; its output carries 1 and 3
ACCENTS = [250, 60, 225, 85, 200, 110, 175]
SECOND = 140                                    # accent of the queued title
CLIPS = {1: WORK + "/program.mp4", 2: WORK + "/input.mp4"}


def shade(card):
    """The brightness of a card, 0 to 255 in the file."""
    return {38: 10, 41: 255, 42: 0}.get(card, 160 + 10 * (card - 20) if card < 30 else 8 + 10 * (card - 30))


def coded(grey):
    return 16 + grey * 219 / 255


CODED = bytes(round(coded(v)) for v in range(256))


def place(n):
    """Where the card of channel n lies: left, top, right, bottom."""
    left, top = 6 + 104 * ((n - 1) % 3), 24 + 40 * ((n - 1) // 3)
    return left, top, left + 96, top + 34


def cards(p):
    """Every card fills the canvas and is clear but for its place, so that a channel shows only there."""
    row, strip = json.dumps(p["inputs"][0]), json.dumps(p["input_audio_strips"][0])
    folder = WORK + "/outputs.freemix/assets"
    for card, n in [(FIRST[n], n) for n in range(1, 7)] + [(QUEUED[n], n) for n in range(1, 7)] + [(38, 0), (41, 1), (42, 2)]:
        grey, (left, top, right, bottom) = shade(card), place(n) if n else (0, 0, W, H)
        png("%s/c%d.png" % (folder, card), W, H, lambda x, y: (grey, grey, grey, 255) if left <= x < right and top <= y < bottom else (0, 0, 0, 0))
        one, sound = json.loads(row), json.loads(strip)
        one.update(id={"value": card}, name="Card %d" % card, kind={"Image": {"config": {"asset_uri": "asset://c%d.png" % card}}})
        sound["input"] = {"value": card}
        p["inputs"].append(one)
        p["input_audio_strips"].append(sound)


def drawn(d):
    """Pictures that the show has drawn for recorder 1. A tick that a loaded computer had no time for is a repeat of the last
    picture without sound. No order acts in it and the movies wait, so it does not count as time that has passed."""
    row = next(r for r in json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"] if (r["kind"], r["id"]) == ("recorder", 1))
    return row["accepted"] - row["repeated"]


class Titles(threading.Thread):
    """Changes the text and the accent of the title on air, one edit after the other, while the operator plays overlays."""

    def __init__(self, d):
        super().__init__(daemon=True)
        self.d, self.sent, self.on, self.why = d, [], True, None

    def change(self, live=True):
        n = len(self.sent)
        now = self.d.agent("titles.get", title="11")
        self.d.order("titles.setFields", title="11", titleRevision=now["titleRevision"], onAir=live, fields=[
            {"field": "1", "text": "%s %d" % ("MWMWMW" if n % 2 else "iii", n % 10)}, {"field": "3", "color": dict.fromkeys(("red", "green", "blue"), ACCENTS[n % len(ACCENTS)]) | {"alpha": 255}}])
        self.sent.append(ACCENTS[n % len(ACCENTS)])

    def run(self):
        try:
            while self.on:
                self.change()
                until = drawn(self.d) + 6
                while self.on and drawn(self.d) < until:
                    time.sleep(0.1)
        except Exception as why:
            self.why = why

    def end(self):
        self.on = False
        self.join(120)
        check("the title on air was changed all the while", self.why is None and not self.is_alive() and len(self.sent) > 8, self.why or "%d edits" % len(self.sent))


class Show:
    def __init__(self, d):
        self.d = d
        self.generation = {r["input"]: r["generation"] for r in d.agent("overlayDesk.sources")["inputs"]}
        # What each output must show after each order: (order, background, one letter a channel, pictures it may take).
        # Letters: - nothing, a the first source, q the queued one, m the mix's own key.
        self.base = {1: 1, 2: 2, 3: 3}
        self.state = {1: ["-"] * 8, 2: ["-"] * 8, 3: ["-"] * 8}
        self.routed = {2, 5, 7, 8}
        self.main = ["-"] * 8
        self.plan = {n: [("the start", MOVIES[self.base[n]][0], "-" * 8, 0)] for n in self.base}

    def note(self, what, takes):
        self.state[1] = list(self.main)
        self.state[2] = [self.main[n - 1] if n in self.routed else "-" for n in CHANNELS]
        for n, rows in self.plan.items():
            now = (MOVIES[self.base[n]][0], "".join(self.state[n]))
            if now != rows[-1][1:3]:
                rows.append((what, *now, takes))

    def settle(self, pictures):
        until, end = drawn(self.d) + pictures, time.monotonic() + 90
        while drawn(self.d) < until:
            must("the show goes on", time.monotonic() < end, "%d of %d pictures after 90 s" % (pictures - until + drawn(self.d), pictures))
            time.sleep(0.05)

    def takes(self, n):
        return 0 if EFFECT[n] == "cut" else LONG

    def take(self, n):
        # Not vMix's OverlayInputNIn: that one cuts, whatever transition the channel is set up with.
        self.d.order("overlayDesk.take", "switch", channel=n, input=str(FIRST[n]), generation=self.generation[str(FIRST[n])])
        self.main[n - 1] = "a"

    def off(self, n):
        self.d.order("overlayDesk.off", "switch", channel=n)
        self.main[n - 1] = "-"

    def play(self, titles):
        d = self.d
        self.settle(FPS)
        for n in (7, 1, 2, 3, 4, 5, 6, 8):
            self.take(n)
            self.note("take %d" % n, self.takes(n))
            self.settle(LONG + 4)
            if n == 7:
                titles.start()
        air = {r["channel"]: (r["source"] and r["source"]["input"], r["queued"]) for r in d.agent("overlayDesk.channels")["channels"]}
        check("eight channels are on air at once, each with its own source and a queue", air == {n: (str(FIRST[n]), 1) for n in CHANNELS}, air)
        # Program cuts to the input on Preview under all eight.
        d.post("/api/switch/cut")
        self.base[1] = 5
        self.note("Program cuts to input 5", 0)
        self.settle(2 * FPS)
        # The outputs of a channel are changed while it is on air.
        d.order("overlayDesk.setOutput", channel=3, output="2", included=True)
        self.routed.add(3)
        self.note("output 2 gets channel 3", 0)
        self.settle(4)
        d.order("overlayDesk.setOutput", channel=5, output="2", included=False)
        self.routed.remove(5)
        self.note("output 2 loses channel 5", 0)
        self.settle(4)
        # Mix 2 has keys of its own. Its output carries channels 1 and 3, so the key on 2 stays away from it.
        for n, card in MIX_KEYS.items():
            d.order("mixes.setOverlay", "switch", mix=2, channel=n, source=str(card), frames=0)
            if n == 1:
                self.state[3][0] = "m"
            self.note("mix 2 gets a key on %d" % n, 0)
            self.settle(4)
        for n in (1, 2, 3, 4, 5, 6, 8, 7):
            if n == 7:
                titles.end()
            d.order("overlayDesk.next", "switch", channel=n, input=str(QUEUED[n]))
            self.main[n - 1] = "q"
            self.note("next of %d" % n, 2 * self.takes(n) + 1)
            self.settle(2 * LONG + 4)
        # The eight orders follow each other without a pause.
        for n in CHANNELS:
            self.off(n)
        self.note("all eight off", None)
        self.settle(LONG + 6)


# ------------------------------------------------------------------ the judge

@functools.lru_cache(maxsize=64)
def background(mark, number):
    return picture(mark, number).translate(CODED)


def spots(box, inset, across, down):
    left, top, right, bottom = box
    return [(x, y) for y in range(top + inset, bottom - inset, down) for x in range(left + inset, right - inset, across)]


SPOTS = {n: spots(place(n), 5, 8, 5) for n in range(1, 7)} | {7: spots((118, 160, 176, 163), 0, 6, 1), 8: spots((264, 130, 310, 166), 0, 6, 5)}
WANT = {n: {"a": coded(shade(FIRST[n])), "q": coded(shade(QUEUED[n]))} for n in range(1, 7)} | {7: {"a": 40}, 8: {"a": coded(GREY[32]), "q": coded(shade(38))}}


def look(raw, left=0, top=0, half=1):
    """(mark, number, letters) of one output's picture. A channel that is in between is '?'."""
    seen = code(raw, left, top, half)
    if seen is None or seen[0] not in GREY:
        return None, None, "?"
    below, letters = background(*seen), ""
    for n in CHANNELS:
        have = [raw[(top + y // half) * W + left + x // half] for x, y in SPOTS[n]]
        def like(value):
            return sum(abs(h - (value if value is not None else below[y * W + x])) < 6 for h, (x, y) in zip(have, SPOTS[n])) >= 0.93 * len(have)
        found = "-" if like(None) else next((k for k, v in WANT[n].items() if like(v)), "?")
        if found == "?" and n in MIX_KEYS and like(coded(shade(MIX_KEYS[n]))):
            found = "m"
        letters += found
    if letters[6] == "a" and half == 1:
        # Two titles have the same box. The accent tells them apart where it is fixed.
        letters = letters[:6] + ("q" if abs(accent(raw) - coded(SECOND)) < 5 else "a") + letters[7:]
    return seen[0], seen[1], letters


def accent(raw):
    return statistics.median(raw[y * W + x] for y in range(140, 160, 2) for x in (16, 17))


def walk(name, plan, seen):
    """Holds every picture of an output to its plan. What is wrong, and how many pictures were on the way between two states."""
    at = next((i for i, (mark, _, letters) in enumerate(seen) if (mark, letters) == plan[0][1:3]), len(seen))
    wrong, moving = [], {}
    if at == len(seen):
        return ["%s never shows its first state %s" % (name, plan[0])], moving, 0
    first = at
    for old, new in zip(plan, plan[1:]):
        while at < len(seen) and (seen[at][0], seen[at][2]) == old[1:3]:
            at += 1
        begin = at
        while at < len(seen) and (seen[at][0], seen[at][2]) != new[1:3]:
            mark, number, letters = seen[at]
            # On the way a channel may show what it had, what it gets or something in between. Nobody else may change.
            strange = mark not in (old[1], new[1]) or any(c not in (a, b, "?") and not (c == "-" and a != b) for a, b, c in zip(old[2], new[2], letters))
            if strange:
                wrong.append("%s, picture %d (%s of input mark %s) at `%s`: %s is neither %s nor %s" % (name, at, number, mark, new[0], letters, old[1:3], new[1:3]))
                break
            at += 1
        if wrong:
            break
        if at == len(seen):
            wrong.append("%s never comes to `%s`: %s after %s; the last picture is %s" % (name, new[0], new[1:3], old[1:3], seen[-1]))
            break
        taken = len({row[:2] for row in seen[begin:at]})
        moving[new[0]] = taken
        if (new[3] or 0) > 1 and not taken:
            wrong.append("%s: `%s` is a cut, and not the transition the channel is set up with" % (name, new[0]))
        if new[3] is not None and taken > new[3]:
            wrong.append("%s: `%s` took %d pictures, not at most %d: %s" % (name, new[0], taken, new[3], [x[2] for x in seen[begin:at]][:20]))
    if not wrong:
        rest = {(m, l) for m, _, l in seen[at:]} - {plan[-1][1:3]}
        if rest:
            wrong.append("%s shows %s after the last order" % (name, rest))
    return wrong, moving, len(seen) - first


N = 4800                                         # a tenth of a second in a Hann window
HANN = [(1 - math.cos(2 * math.pi * i / N)) / N * 2 for i in range(N)]
WAVES = {f: [[wave(2 * math.pi * f * i / 48000) for i in range(N)] for wave in (math.sin, math.cos)] for _, f in MOVIES.values()}


def decibel(v):
    return 20 * math.log10(max(v, 1e-6))


def tones(path):
    """(whole, level in dB of each movie's tone) of every fifth tenth of a second that is not silent. `whole` says that the sound
    did not stop within it: it does where the show left out a tick."""
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"], capture_output=True).stdout
    sound = array.array("f")
    sound.frombytes(raw[:len(raw) // 4 * 4])
    out = []
    for at in range(N, len(sound) - 2 * N, 5 * N):
        loud = [max(map(abs, sound[i:i + 480])) > 0.004 for i in range(at - 960, at + N + 960, 480)]
        if any(loud):
            part = list(map(operator.mul, sound[at:at + N], HANN))
            out.append((all(loud), {f: decibel(math.hypot(*(sum(map(operator.mul, part, wave)) for wave in WAVES[f]))) for f in WAVES}))
    return out


def grid_cell(name, plan, seen):
    """Holds one cell of the grid to the plan of what it shows. A grid is drawn less often on a computer that is short of time,
    so it may jump over a state. It never goes back, and never shows what is not in the plan."""
    at = next((i for i, x in enumerate(seen) if (x[0], x[2]) == plan[0][1:3]), None)
    if at is None:
        return ["%s never shows %s" % (name, plan[0][1:3])]
    stage = 0
    for i, (mark, number, letters) in enumerate(seen[at:], at):
        if (mark, letters) == plan[stage][1:3]:
            continue
        ahead = next((k for k in range(stage + 1, len(plan)) if (mark, letters) == plan[k][1:3]), None)
        if ahead is not None:
            stage = ahead
            continue
        on_the_way = next((k for k in range(stage, len(plan) - 1) if mark in (plan[k][1], plan[k + 1][1]) and all(
            c in (a, b, "?") and (c != "?" or a != b) or c == "-" and a != b for a, b, c in zip(plan[k][2], plan[k + 1][2], letters))), None)
        if on_the_way is None:
            return ["%s, picture %d (input mark %s, %s): %s after `%s`" % (name, i, mark, number, letters, plan[stage][0])]
        stage = on_the_way
    return [] if stage == len(plan) - 1 else ["%s stays at `%s`" % (name, plan[stage][0])]


def main():
    receivers = {3: lab.FfmpegListener(WORK, key="mix", name="mix"), 4: lab.FfmpegListener(WORK, key="grid", name="grid")}
    def edit(p):
        cards(p)
        p["audio_buses"].append({"id": {"value": 2}, "name": "Bus 2", "sends": []})
        ids = [o["id"]["value"] for o in p["outputs"]]
        must("a new show has outputs 1 to 4", ids == [1, 2, 3, 4], ids)
        p["stream_targets"] = [{"id": n, "name": "T%d" % n, "protocol": "Rtmp", "endpoint": "rtmp://127.0.0.1:%d/live" % r.port, "backup_endpoint": None, "key": r.key, "output": {"value": n}, "startup": "Stopped",
                                "running": False, "video_bitrate_kbps": 3000, "reconnect_delay_ms": 200, "reconnect_attempts": 50, "srt_latency_ms": None, "srt_passphrase": None} for n, r in receivers.items()]
    bundle = new_show("outputs", FPS, [(n, "Movie %d" % n, mark, LENGTH, tone) for n, (mark, tone) in MOVIES.items()], 1, 5, edit)
    for r in receivers.values():
        r.start()
    d = Daemon(bundle, "--record-program", CLIPS[1], "--record-program-2", CLIPS[2], "--record-output", "1", "--record-output-2", "2", "--allow-stream", "3", "--allow-stream", "4")
    for number, name in ((11, "Lower third"), (12, "Second title")):
        d.order("designs.create", title=str(number), name=name, preset="lower_third", width=W, height=H)
    d.order("titles.setFields", title="12", titleRevision=d.agent("titles.get", title="12")["titleRevision"], fields=[{"field": "3", "color": dict.fromkeys(("red", "green", "blue"), SECOND) | {"alpha": 255}}])
    titles = Titles(d)
    titles.change(live=False)
    d.order("mixes.configure", mix=2, name="Two", program="3")
    d.remote("route", "set", "1", "1", "program", "--audio", "master", "--overlays", "all")
    d.remote("route", "set", "2", "2", "input:2", "--audio", "follow", "--overlays", "routed")
    d.remote("route", "set", "3", "3", "mix:2", "--audio", "follow", "--overlays", "channels:1,3")
    d.remote("route", "set", "4", "4", "grid:output:1,program,output:2,mix:2", "--audio", "bus:2")
    d.remote("mixer", "bus", "2", "gain", "-12")
    show = Show(d)
    for n in CHANNELS:
        d.order("overlayDesk.setTransition", channel=n, transition=EFFECT[n], frames=max(1, show.takes(n)))
        for output in ("2",) if n in show.routed else ():
            d.order("overlayDesk.setOutput", channel=n, output=output, included=True)
        d.order("overlayDesk.enqueue", "switch", channel=n, input=str(QUEUED[n]), generation=show.generation[str(QUEUED[n])])
    d.order("overlayDesk.setAppearance", channel=8, position="bottom_right", border="thick_white")
    for n in (1, 2):
        d.post("/api/record/start", recorder=n)
    for n in receivers:
        d.post("/api/stream/start", target=n)
    def live():
        rows = json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"]
        return [(r["kind"], r["id"], r["state"]) for r in rows if r["state"] in ("live", "recording")]
    end = time.monotonic() + 40
    while len(live()) < 4:
        must("two recorders and two streams run", time.monotonic() < end, d.http("GET", "/api/media/status", key="viewer")[1])
        time.sleep(0.2)
    note("live: %s" % live())
    show.play(titles)
    must("the movies are longer than the show", drawn(d) < LENGTH - 8 * FPS, "%d pictures were drawn" % drawn(d))
    note("%d pictures drawn in %d ticks" % (drawn(d), d.status()["frame"]))
    for n in receivers:
        d.post("/api/stream/stop", target=n)
    end = time.monotonic() + 30
    while len(live()) > 2 and time.monotonic() < end:
        time.sleep(0.1)
    d.stop()
    for r in receivers.values():
        r.end()
        CLIPS[3 if r.name == "mix" else 4] = r.takes()[-1]
    note("orders asked again: %s" % (d.again or "none"))
    with open(WORK + "/plan.json", "w") as f:
        json.dump({"plan": show.plan, "clips": CLIPS, "sent": titles.sent}, f)
    judge(show.plan, titles.sent)


def wide(raw):
    """Whether the first line of the title is the wide text or the narrow one."""
    return sum(raw[y * W + x] > 150 for y in range(138, 150) for x in range(50, 72)) > 8


def judge(plan, sent):
    names = {1: "output 1 (Program, all channels)", 2: "output 2 (input 2, routed channels)", 3: "output 3 (mix 2, channels 1 and 3)"}
    shown = []
    for n, name in names.items():
        seen = []
        for raw in luma(CLIPS[n]):
            seen.append(look(raw))
            if n == 1 and seen[-1][2][6] == "a":
                now = (min(ACCENTS, key=lambda a: abs(accent(raw) - coded(a))), wide(raw))
                if not shown or shown[-1] != now:
                    shown.append(now)
        wrong, moving, count = walk(name, plan[n], seen)
        for line in wrong[:6]:
            note("WRONG " + line)
        note("%s: new pictures on the way between two states: %s" % (name, ", ".join("%s %d" % x for x in moving.items())))
        check("%s: every picture is one of its %d states in order, or on the way between two" % (name, len(plan[n])), not wrong, "%d pictures" % count)
    orders = [(a, bool(i % 2)) for i, a in enumerate(sent)]
    check("each edit of the title on air is in Program, text and colour in one picture, in the order they were made", shown == orders, "%d edits%s" % (len(orders), "" if shown == orders else ": %s, sent %s" % (shown, orders)))

    cells = [[look(raw, x, y, 2) for y in (0, H // 2) for x in (0, W // 2)] for raw in luma(CLIPS[4])]
    # At half size the two titles look the same.
    whole = {n: [(what, mark, letters[:6] + letters[6].replace("q", "a") + letters[7:], 0) for what, mark, letters, _ in plan[n]] for n in (1, 2)}
    clean = {k: [row[:2] + ("-" * 8, 0) for row in plan[n]] for k, n in ((1, 1), (3, 3))}
    clean = {k: [row for i, row in enumerate(rows) if not i or row[1] != rows[i - 1][1]] for k, rows in clean.items()}
    for k, (name, rows) in enumerate((("output 1 whole", whole[1]), ("Program without overlays", clean[1]), ("output 2 whole", whole[2]), ("mix 2 without overlays", clean[3]))):
        wrong = grid_cell(name, rows, [row[k] for row in cells])
        check("output 4, cell %d shows %s and nothing else" % (k + 1, name), not wrong, wrong or "%d pictures" % len(cells))
    late = {}
    for nested, straight, *_ in cells:
        if None not in (nested[0], straight[0]):
            by = straight[1] - nested[1] if nested[0] == straight[0] else "another input"
            late[by] = late.get(by, 0) + 1
    note("output 1 in the grid is behind Program beside it by, in frames: %s" % late)
    check("an output in the grid is drawn in the same frame as Program beside it, also at the cut", set(late) == {0}, late)
    apart = [(a[2], c[2]) for a, _, c, _ in cells for n in (2, 7, 8) if "?" not in a[2][n - 1] + c[2][n - 1] and a[2][n - 1] != c[2][n - 1]]
    check("two outputs in the grid have the channels they share at the same stage", not apart, apart[:5] or None)

    # A sine at an eighth of full scale is -18 dB. Every movie is on Master, as audio does not follow video in a new show.
    every = [f for _, f in MOVIES.values()]
    for n, name, wanted, level in ((1, "Master", every, -18), (2, "the sound of input 2", [700], -18), (3, "the sound of input 3, which mix 2 shows", [1100], -18), (4, "bus 2, 12 dB lower", every, -30)):
        rows = tones(CLIPS[n])
        unbroken = [r for good, r in rows if good]
        must("output %d has sound to judge" % n, len(unbroken) >= 20, "%d stretches" % len(unbroken))
        off = max(abs(statistics.median(r[f] for r in unbroken) - level) for f in wanted)
        steady = sum(all(abs(r[f] - level) < 1.5 for f in wanted) for r in unbroken)
        other = max((r[f] for _, r in rows for f in every if f not in wanted), default=None)
        check("output %d carries %s%s" % (n, name, "" if other is None else " and no other tone"), off < 1 and steady >= 0.95 * len(unbroken) and (other is None or other < -45),
              "%d of %d stretches at %d dB%s" % (steady, len(unbroken), level, "" if other is None else ", the loudest other tone at %.0f dB" % other))


if __name__ == "__main__":
    try:
        run("overlay_outputs", main)
    finally:
        lab.end_all()
