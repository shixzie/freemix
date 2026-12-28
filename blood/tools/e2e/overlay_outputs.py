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
import array, collections, functools, json, math, operator, statistics, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
import stream_lab as lab
from schedule_media import H, W, picture
from switcher_kit import WORK, Daemon, NoVerdict, check, code, luma, must, new_show, note, png, run

FPS, LENGTH, LONG = 15, 3000, 6                 # an overlay's transition takes LONG show frames
# input: (mark, tone in Hz). 4 is the movie in overlay channel 8, 5 the second input that Program cuts to.
MOVIES = {1: (8, 400), 2: (14, 700), 3: (20, 1100), 4: (32, 1700), 5: (26, 2600)}
GREY = {mark: 64 + 3 * mark for mark, _ in MOVIES.values()}
CHANNELS = range(1, 9)
DOOR = {2: "vMix", 3: "HTTP", 5: "HTTP", 6: "vMix"}   # who takes these channels and puts them off; the others an agent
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


RATES = []                                      # (pictures in recorder 1, a grid is drawn on one tick in so many, times that this fell)


def drawn(d):
    """Pictures that the show has drawn for recorder 1. A tick that a loaded computer had no time for is a repeat of the last
    picture without sound. No order acts in it and the movies wait, so it does not count as time that has passed."""
    now = json.loads(d.http("GET", "/api/media/status", key="viewer")[1])
    row = next(r for r in now["destinations"] if (r["kind"], r["id"]) == ("recorder", 1))
    less = now.get("shedding") or {"multiview_every": 1, "taken": 0}
    RATES.append((row["accepted"], less["multiview_every"], less["taken"]))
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
        # What each output must show after each order: (order, background, one letter a channel, the channel that plays its
        # transition or 0 where all is done in one picture).
        # Letters: - nothing, a the first source, q the queued one, m the mix's own key.
        self.base = {1: 1, 2: 2, 3: 3}
        self.state = {1: ["-"] * 8, 2: ["-"] * 8, 3: ["-"] * 8}
        self.routed = {2, 5, 7, 8}
        self.main = ["-"] * 8
        self.plan = {n: [("the start", MOVIES[self.base[n]][0], "-" * 8, 0)] for n in self.base}

    def note(self, what, plays=0):
        self.state[1] = list(self.main)
        self.state[2] = [self.main[n - 1] if n in self.routed else "-" for n in CHANNELS]
        for n, rows in self.plan.items():
            now = (MOVIES[self.base[n]][0], "".join(self.state[n]))
            if now != rows[-1][1:3]:
                rows.append((what, *now, plays if plays and EFFECT[plays] != "cut" else 0))

    def settle(self, pictures):
        until, end = drawn(self.d) + pictures, time.monotonic() + 90
        while drawn(self.d) < until:
            must("the show goes on", time.monotonic() < end, "%d of %d pictures after 90 s" % (pictures - until + drawn(self.d), pictures))
            time.sleep(0.05)

    def takes(self, n):
        return 0 if EFFECT[n] == "cut" else LONG

    def take(self, n):
        # Whoever asks, the channel plays the transition that it is set up with.
        if DOOR.get(n) == "vMix":
            self.d.function("OverlayInput%dIn" % n, Input="Card %d" % FIRST[n])
        elif DOOR.get(n) == "HTTP":
            self.d.post("/api/overlays", channel=n, source=FIRST[n], active=True)
        else:
            self.d.order("overlayDesk.take", "switch", channel=n, input=str(FIRST[n]), generation=self.generation[str(FIRST[n])])
        self.main[n - 1] = "a"

    def off(self, n):
        if DOOR.get(n) == "vMix":
            self.d.function("OverlayInput%dOut" % n)
        elif DOOR.get(n) == "HTTP":
            self.d.post("/api/overlays", channel=n, active=False)
        else:
            self.d.order("overlayDesk.off", "switch", channel=n)
        self.main[n - 1] = "-"

    def play(self, titles):
        d = self.d
        self.settle(FPS)
        for n in (7, 1, 2, 3, 4, 5, 6, 8):
            self.take(n)
            self.note("take %d" % n, n)
            self.settle(LONG + 4)
            if n == 7:
                titles.start()
        air = {r["channel"]: (r["source"] and r["source"]["input"], r["queued"]) for r in d.agent("overlayDesk.channels")["channels"]}
        check("eight channels are on air at once, each with its own source and a queue", air == {n: (str(FIRST[n]), 1) for n in CHANNELS}, air)
        # Program cuts to the input on Preview under all eight.
        d.post("/api/switch/cut")
        self.base[1] = 5
        self.note("Program cuts to input 5")
        self.settle(2 * FPS)
        # The outputs of a channel are changed while it is on air.
        d.order("overlayDesk.setOutput", channel=3, output="2", included=True)
        self.routed.add(3)
        self.note("output 2 gets channel 3")
        self.settle(4)
        d.order("overlayDesk.setOutput", channel=5, output="2", included=False)
        self.routed.remove(5)
        self.note("output 2 loses channel 5")
        self.settle(4)
        # Mix 2 has keys of its own. Its output carries channels 1 and 3, so the key on 2 stays away from it.
        for n, card in MIX_KEYS.items():
            d.order("mixes.setOverlay", "switch", mix=2, channel=n, source=str(card), frames=0)
            if n == 1:
                self.state[3][0] = "m"
            self.note("mix 2 gets a key on %d" % n)
            self.settle(4)
        for n in (1, 2, 3, 4, 5, 6, 8, 7):
            if n == 7:
                titles.end()
            d.order("overlayDesk.next", "switch", channel=n, input=str(QUEUED[n]))
            self.main[n - 1] = "q"
            self.note("next of %d" % n, n)
            self.settle(LONG + 4)
        for n in CHANNELS:
            self.off(n)
            self.note("off %d" % n, n)
            self.settle(LONG + 4)


# ------------------------------------------------------------------ the judge

@functools.lru_cache(maxsize=64)
def background(mark, number):
    return picture(mark, number).translate(CODED)


def spots(box, inset, across, down):
    left, top, right, bottom = box
    return [(x, y) for y in range(top + inset, bottom - inset, down) for x in range(left + inset, right - inset, across)]


SPOTS = {n: spots(place(n), 5, 8, 5) for n in range(1, 7)} | {7: spots((118, 160, 176, 163), 0, 6, 1), 8: spots((264, 130, 310, 166), 0, 6, 5)}   # not on the movie's digits
WANT = {n: {"a": coded(shade(FIRST[n])), "q": coded(shade(QUEUED[n]))} for n in range(1, 7)} | {7: {"a": 40, "q": 40}, 8: {"a": coded(GREY[32]), "q": coded(shade(38))}}

# One recorded picture: the input below and its picture's number, one letter a channel, and the brightness at the spots of each
# channel. A letter is '?' where the channel is neither away nor whole.
Shot = collections.namedtuple("Shot", "mark number letters have")


def below(mark, number, n):
    whole = background(mark, number)
    return [whole[y * W + x] for x, y in SPOTS[n]]


def look(raw, left=0, top=0, half=1):
    seen = code(raw, left, top, half)
    if seen is None or seen[0] not in GREY:
        return Shot(None, None, "?", {})
    letters, all_have = "", {}
    for n in CHANNELS:
        have, under = [raw[(top + y // half) * W + left + x // half] for x, y in SPOTS[n]], below(*seen, n)
        like = lambda wanted: sum(abs(h - w) < 6 for h, w in zip(have, wanted)) >= 0.93 * len(have)
        found = "-" if like(under) else next((k for k, v in WANT[n].items() if like([v] * len(have))), "?")
        if found == "?" and n in MIX_KEYS and like([coded(shade(MIX_KEYS[n]))] * len(have)):
            found = "m"
        letters += found
        all_have[n] = have
    if letters[6] == "a" and half == 1:
        # Two titles have the same box. The accent tells them apart where it is fixed.
        letters = letters[:6] + ("q" if abs(accent(raw) - coded(SECOND)) < 5 else "a") + letters[7:]
    return Shot(*seen, letters, all_have if half == 1 else {})


def accent(raw):
    return statistics.median(raw[y * W + x] for y in range(140, 160, 2) for x in (16, 17))


def inside(n, x, y):
    """Whether a point of the canvas belongs to the source of channel n where it lies at rest. None in the left half of channel 8:
    there it does, but its white border and the movie's digits have a brightness of their own."""
    left, top, right, bottom = place(n) if n < 7 else (209, 115, 315, 175)
    if not (left <= x < right and top <= y < bottom):
        return False
    return None if n == 8 and x < 264 else True


def share(kind, n, step, long, enters, x, y):
    """How much of channel n's source a point shows at a step of its transition, 0 to 1."""
    k = step if enters else long - step
    if kind == "fade":
        return k / long if inside(n, x, y) else 0
    if kind == "wipe":
        return x < W * k // long and inside(n, x, y)
    if kind == "vertical_wipe":
        return y < H * k // long and inside(n, x, y)
    if kind == "slide":
        return inside(n, x + W - W * k // long, y)
    if kind == "zoom":
        wide, high = W * k // long, H * k // long
        return wide > 0 and high > 0 and inside(n, (x - (W - wide) / 2) * W / wide, (y - (H - high) / 2) * H / high)
    # Merge: the two halves of the new picture come in from both sides over the old one. Here one of the two is empty.
    half = W // 2 * step // long
    if not enters:
        return half <= x < W - half and inside(n, x, y)
    return inside(n, x + W // 2 - half if x < half else x - W // 2 + half, y) if x < half or x >= W - half else False


@functools.lru_cache(maxsize=None)
def shares(kind, n, step, long, enters):
    """`share` for each spot of the channel; None where an edge passes closer than two pixels, as an encoder softens edges."""
    out = []
    for x, y in SPOTS[n]:
        near = {share(kind, n, step, long, enters, x + dx, y + dy) for dx in (-2, 0, 2) for dy in (-2, 0, 2)}
        out.append(near.pop() if len(near) == 1 else None)
    return out


def fits(shot, n, letter, kind, step, long, enters):
    """Whether channel n stands in the picture as its transition has it at this step."""
    have, under, card = shot.have[n], below(shot.mark, shot.number, n), WANT[n][letter]
    if n == 7:
        # The title has a move of its own, which goes on top of the fade. It is never further than the fade, nor far behind it.
        shown = statistics.median((h - u) / (card - u) for h, u in zip(have, under))
        k = (step if enters else long - step) / long
        return kind == "fade" and k * k - 0.05 <= shown <= k + 0.04
    pairs = [(h, u + (card - u) * s) for h, u, s in zip(have, under, shares(kind, n, step, long, enters)) if s is not None]
    return sum(abs(h - w) < 6 for h, w in pairs) >= 0.97 * len(pairs)


def fresh(shots):
    """[(place in the file, shot)] without the pictures that repeat the one before, and what is wrong with the numbers: a movie
    goes on by one picture a tick, and what stands on it does not change while it waits."""
    out, wrong = [], []
    for i, shot in enumerate(shots):
        if shot.mark is None:
            wrong.append("picture %d shows no input" % i)
            continue
        old = out[-1][1] if out else None
        if old and shot[:2] == old[:2]:
            if shot.letters != old.letters:
                wrong.append("picture %d repeats number %d of input mark %d, but with %s, not %s" % (i, shot.number, shot.mark, shot.letters, old.letters))
            continue
        if old and shot.mark == old.mark and shot.number != old.number + 1:
            wrong.append("picture %d jumps from number %d to %d of input mark %d" % (i, old.number, shot.number, shot.mark))
        out.append((i, shot))
    return out, wrong


def named(run, n, letter, enters):
    """Which transition of the kinds used here the pictures of `run` do show, for the message."""
    for kind in sorted({k for k in EFFECT.values() if k != "cut"}):
        for long in range(2, 41):
            for first in range(1, 4):
                if len(run) >= long - 1 and all(fits(s, n, letter, kind, k, long, enters) for k, (_, s) in enumerate(run[first - 1:first + long - 2], 1)):
                    return "it is a %s of %d" % (kind, long)
    return "it is none of the kinds in use"


def walk(name, plan, shots):
    """Holds every picture of an output to its plan, the first and the last included: a state stands still, and between two of them
    stand exactly the pictures of the one transition that was ordered, each at its step. What is wrong, the transitions that were
    held to their kind and length, and {place in the file: channel that moves there}."""
    seen, wrong = fresh(shots)
    if not seen or (seen[0][1].mark, seen[0][1].letters) != plan[0][1:3]:
        return wrong + ["%s does not begin with %s: %s" % (name, plan[0][1:3], seen and seen[0][1][:3])], [], {}
    rest = lambda row, i: i < len(seen) and (seen[i][1].mark, seen[i][1].letters) == row[1:3]
    at, played, moving = 0, [], {}
    for old, new in zip(plan, plan[1:]):
        while rest(old, at):
            at += 1
        if at == len(seen):
            wrong.append("%s never comes to `%s`" % (name, new[0]))
            break
        n, still = new[3], lambda letters: letters[:new[3] - 1] + letters[new[3]:]
        if n:
            # The first steps of a wipe may look as before and its last as after. So the step 0 is looked for.
            letter, enters = (new[2][n - 1], True) if new[2][n - 1] != "-" else (old[2][n - 1], False)
            alone = lambda s: s.mark == new[1] and still(s.letters) == still(new[2])
            start = next((z for z in range(at - 1, max(at - 1 - LONG, -1), -1) if rest(new, z + LONG) and all(
                alone(s) and fits(s, n, letter, EFFECT[n], k, LONG, enters) for k, (_, s) in enumerate(seen[z + 1:z + LONG], 1))), None)
            if start is None:
                way = seen[at:next((i for i in range(at, len(seen)) if rest(new, i)), at + 2 * LONG)]
                odd = next(("; %s is another channel's or input's" % (s[:3],) for _, s in way if not alone(s)), "")
                wrong.append("%s at `%s`, picture %d: not a %s of %d pictures, %s%s: %s" % (name, new[0], seen[at][0], EFFECT[n], LONG,
                    "%d pictures lie between the two states" % len(way), odd or "; " + named(seen[at - 1:at + 60], n, letter, enters), " ".join(s.letters for _, s in way[:14])))
                break
            moving |= {seen[i][0]: n for i in range(start + 1, start + LONG)}
            played.append(new[0])
            at = start + LONG
        elif not rest(new, at):
            wrong.append("%s at `%s`, picture %d: %s follows %s, not %s" % (name, new[0], seen[at][0], seen[at][1][:3], old[1:3], new[1:3]))
            break
    else:
        odd = next((s for i, (_, s) in enumerate(seen) if i >= at and not rest(plan[-1], i)), None)
        if odd:
            wrong.append("%s shows %s after the last order" % (name, odd[:3]))
    return wrong, played, moving


TICK = 48000 // FPS                             # samples
HANN = [(1 - math.cos(2 * math.pi * i / TICK)) / TICK * 2 for i in range(TICK)]
WAVES = {f: [[wave(2 * math.pi * f * i / 48000) for i in range(TICK)] for wave in (math.sin, math.cos)] for _, f in MOVIES.values()}


def decibel(v):
    return 20 * math.log10(max(v, 1e-6))


def sound(path):
    """The sound of a recording, from the first picture on."""
    said = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,start_time", "-of", "json", path], capture_output=True).stdout
    start = {s["codec_type"]: float(s["start_time"]) for s in json.loads(said)["streams"] if s["codec_type"] in ("audio", "video")}
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"], capture_output=True).stdout
    out = array.array("f")
    out.frombytes(raw[:len(raw) // 4 * 4])
    return out[max(0, round((start["video"] - start["audio"]) * 48000)):]


def tones(samples, count, holes, wanted, level):
    """Judges every one of `count` ticks. `holes` are the ticks for which the show mixed nothing, as their picture is a repeat; an
    encoder spreads such an edge into the tick beside it, which must have sound and is not measured. (ticks measured, ticks beside
    a hole, what is wrong, the loudest other tone)"""
    measured, beside, wrong, other = 0, 0, [], -120
    # The last tick may be cut off by the end of the file, and the first has the encoder's beginning.
    for i in range(1, min(count, len(samples) // TICK) - 1):
        if i in holes:
            continue
        part = samples[i * TICK:(i + 1) * TICK]
        near = i - 1 in holes or i + 1 in holes
        loud = [max(map(abs, part[k:k + 320])) > 0.004 for k in range(0, TICK, 320)]
        if near:
            beside += 1
            if sum(loud) < 5:
                wrong.append((i, "silent"))
            continue
        measured += 1
        if not all(loud):
            wrong.append((i, "silent" if not any(loud) else "broken"))
            continue
        part = list(map(operator.mul, part, HANN))
        have = {f: decibel(math.hypot(*(sum(map(operator.mul, part, wave)) for wave in WAVES[f]))) for f in WAVES}
        off = {f: round(v) for f, v in have.items() if (abs(v - level) >= 1.5 if f in wanted else v >= -45)}
        other = max([other] + [v for f, v in have.items() if f not in wanted])
        if off:
            wrong.append((i, "%s dB" % off))
    if len(samples) // TICK < count - 4:
        wrong.append((len(samples) // TICK, "the sound ends %d ticks before the picture" % (count - len(samples) // TICK)))
    return measured, beside, wrong, other


CELLS = ("output 1 whole", "Program without overlays", "output 2 whole", "mix 2 without overlays")


def judge_grid(cells, straight, moving, rates):
    """Holds each picture of the grid to the recordings of outputs 1 to 3 on the same tick. `cells` has four shots a picture,
    `straight` the shots of the outputs and `moving` what walk says of them. A new picture shows the tick it is made for; a repeat
    is allowed only where the daemon said that it draws a grid less often. (what is wrong, pictures that differ, the tick of
    recorder 1 on which the grid's first picture lies)"""
    where = {n: {} for n in straight}
    for n, shots in straight.items():
        for i, shot in enumerate(shots):
            where[n].setdefault(shot[:2], i)
    wrong, news, last = [], [], None
    for i, four in enumerate(cells):
        key = tuple(shot[:3] for shot in four)
        if key == last:
            continue
        last = key
        at = [where[n].get(shot[:2]) for n, shot in zip((1, 1, 2, 3), four)]
        if None in at:
            wrong.append("grid picture %d has a cell that is in no recording: %s" % (i, key))
        else:
            news.append((i, at))
    if not news:
        return wrong or ["the grid has no picture"], [], 0
    usual = lambda values: collections.Counter(values).most_common(1)[0][0]
    shift, apart = usual(at[1] - i for i, at in news), [usual(at[k] - at[1] for _, at in news) for k in (2, 3)]
    for i, at in news:
        if at[0] != at[1] or at[1] - i != shift or [at[2] - at[1], at[3] - at[1]] != apart:
            wrong.append("grid picture %d is not of its own tick: its cells are pictures %s of the recordings, not %s" % (i, at, [i + shift, i + shift, i + shift + apart[0], i + shift + apart[1]]))
            continue
        for k, n in ((0, 1), (2, 2)):
            # At half size the two titles look the same.
            want, have = straight[n][at[k]].letters, cells[i][k].letters
            want, move = want[:6] + want[6].replace("q", "a") + want[7:], moving[n].get(at[k])
            odd = [c + 1 for c in range(8) if want[c] != have[c] and c + 1 != move]
            if odd:
                wrong.append("grid picture %d, %s: %s, but the recording of that output has %s" % (i, CELLS[k], have, want))
        for k in (1, 3):
            if cells[i][k].letters != "-" * 8:
                wrong.append("grid picture %d, %s: %s" % (i, CELLS[k], cells[i][k].letters))
    # The daemon draws a grid on each tick, or on each second, fourth or eighth that divides evenly. Which of them that are is
    # not said, so the one of eight is taken that fits best. What the status said twice held in between.
    made, repeats = {i + shift for i, _ in news}, {i for i, (a, b) in enumerate(zip(straight[1][1:], straight[1]), 1) if a[:2] == b[:2]}
    due = set()
    rates = sorted(rates)
    ends = range(shift + 1, shift + len(cells) - 1)
    spans = [(a[0] + 3, b[0] - 3, a[1]) for a, b in zip(rates, rates[1:]) if a[1:] == b[1:]]
    missing = min(([i for a, b, every in spans for i in range(a, b) if (i + phase) % every == 0 and i in ends and i not in repeats and i not in made] for phase in range(8)), key=len)
    slowest = max([every for _, every, _ in rates], default=1)
    lazy = max(((b[0] - a[0], a[0]) for a, b in zip(news, news[1:])), default=(0, 0))
    tail = len(cells) - 1 - news[-1][0]
    if missing:
        wrong.append("the grid was not drawn on %d ticks on which the daemon said it draws it, such as %s" % (len(missing), missing[:5]))
    # Ticks that the show left out may fall on the one that was due.
    for long, start in (lazy, (tail, news[-1][0])):
        skipped = sum(i in repeats for i in range(start + shift, start + shift + long + 1))
        if long > slowest * (1 + skipped) + 1:
            wrong.append("the grid stands still for %d pictures from %d on; the daemon said it draws one tick in %d at worst, and left out %d" % (long, start, slowest, skipped))
    return wrong, news, shift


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
    note("taken and put off through vMix: channels %s; through HTTP: %s" % tuple(", ".join(str(n) for n in DOOR if DOOR[n] == door) for door in ("vMix", "HTTP")))
    show.play(titles)
    if drawn(d) >= LENGTH - 8 * FPS:
        raise NoVerdict("the computer was too slow for this script: the movies ended before the show, after %d pictures" % drawn(d))
    note("%d pictures drawn in %d ticks" % (drawn(d), d.status()["frame"]))
    # The grid first: what is in its last picture is then in all the other recordings.
    for n in sorted(receivers, reverse=True):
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
        json.dump({"plan": show.plan, "clips": CLIPS, "sent": titles.sent, "rates": RATES, "holes": d.holes()}, f)
    judge(show.plan, titles.sent, RATES, d.holes(), d.blame)


def wide(raw):
    """Whether the first line of the title is the wide text or the narrow one."""
    return sum(raw[y * W + x] > 150 for y in range(138, 150) for x in range(50, 72)) > 8


def judge(plan, sent, rates, reported, blame):
    names = {1: "output 1 (Program, all channels)", 2: "output 2 (input 2, routed channels)", 3: "output 3 (mix 2, channels 1 and 3)"}
    shown, straight, moving, holes = [], {}, {}, {}
    for n, name in names.items():
        seen = straight[n] = []
        for raw in luma(CLIPS[n]):
            seen.append(look(raw))
            if n == 1 and seen[-1].letters[6:7] == "a":
                now = (min(ACCENTS, key=lambda a: abs(accent(raw) - coded(a))), wide(raw))
                if not shown or shown[-1] != now:
                    shown.append(now)
        wrong, played, moving[n] = walk(name, plan[n], seen)
        for line in wrong[:6]:
            note("WRONG " + line)
        blame(wrong)
        check("%s: every picture from the first to the last is one of its %d states in order, or one step of the one transition between two" % (name, len(plan[n])), not wrong,
              "%d pictures, %d of them different; the kind and the length of %d transitions (the title's within bounds, as it moves by itself too): %s" % (len(seen), len(fresh(seen)[0]), len(played), ", ".join(played) or "none"))
        holes[n] = {i for i, (a, b) in enumerate(zip(seen[1:], seen), 1) if a[:2] == b[:2]}
    same = (reported.get("recorder 1", 0), reported.get("recorder 2", 0))
    blame("" if (len(holes[1]), len(holes[2])) == same else "more are repeated")
    check("the recordings repeat a picture only where the daemon left out a tick", (len(holes[1]), len(holes[2])) == same and len(holes[3]) <= reported.get("stream 3", 0),
          "%s and %s repeated in the recordings, the daemon says %s; %d of %d in the stream" % (len(holes[1]), len(holes[2]), same, len(holes[3]), reported.get("stream 3", 0)))
    orders = [(a, bool(i % 2)) for i, a in enumerate(sent)]
    check("each edit of the title on air is in Program, text and colour in one picture, in the order they were made", shown == orders, "%d edits%s" % (len(orders), "" if shown == orders else ": %s, sent %s" % (shown, orders)))

    cells = [[look(raw, x, y, 2) for y in (0, H // 2) for x in (0, W // 2)] for raw in luma(CLIPS[4])]
    wrong, news, shift = judge_grid(cells, straight, moving, rates)
    for line in wrong[:6]:
        note("WRONG " + line)
    blame(wrong)
    every = sorted({every for _, every, _ in rates})
    check("output 4 (a grid): all four cells of each picture show what outputs 1 and 2, Program and mix 2 show on that same tick, and it is drawn as often as the daemon says", not wrong,
          "%d pictures, %d of them different; the daemon drew a grid on one tick in %s" % (len(cells), len(news), ", ".join(map(str, every))))
    for k, n in ((0, 1), (2, 2)):
        there = {(cells[i][k].mark, cells[i][k].letters) for i, _ in news}
        never = [what for what, mark, letters, _ in plan[n] if (mark, letters[:6] + letters[6].replace("q", "a") + letters[7:]) not in there]
        note("states of output %d that no picture of the grid caught: %s" % (n, ", ".join(never) or "none"))

    # A sine at an eighth of full scale is -18 dB. Every movie is on Master, as audio does not follow video in a new show.
    holes[4] = {i - shift for i in holes[1]}
    every = [f for _, f in MOVIES.values()]
    few = []
    for n, name, wanted, level in ((1, "Master", every, -18), (2, "the sound of input 2", [700], -18), (3, "the sound of input 3, which mix 2 shows", [1100], -18), (4, "bus 2, 12 dB lower", every, -30)):
        count = len(cells) if n == 4 else len(straight[n])
        measured, beside, wrong, other = tones(sound(CLIPS[n]), count, holes[n], wanted, level)
        check("output %d carries %s%s on every tick that the show did not leave out" % (n, name, "" if wanted == every else " and no other tone"), not wrong,
              "%d ticks measured at %d dB%s, %d beside a hole have sound, %d holes%s" % (measured, level, "" if wanted == every else ", the loudest other tone at %.0f dB" % other, beside, len(holes[n]),
                                                                                        "; wrong: %d, %s" % (len(wrong), wrong[:8]) if wrong else ""))
        few += [measured] if measured < 300 else []
    if few:
        raise NoVerdict("the show left out so many ticks that only %s could be measured for their sound" % few)


# ------------------------------------------------------------------ the judge judged

def acted(plan, hold=20, spoil=None):
    """Shots of a show that keeps to `plan`, each state for `hold` pictures. `spoil` may change a transition: (channel, kind, long)."""
    out, number = [], 40
    def add(mark, letters, move=None):
        nonlocal number
        number += 1
        have = {}
        for n in CHANNELS:
            under, c = below(mark, number, n), letters[n - 1]
            have[n] = under if c in "-?" else [WANT[n].get(c) or coded(shade(MIX_KEYS[n]))] * len(under)
            if move and move[0] == n:
                _, letter, kind, step, long, enters = move
                part = [share(kind, n, step, long, enters, x, y) or 0 for x, y in SPOTS[n]] if n < 7 or n == 8 else [(step if enters else long - step) / long] * len(under)
                have[n] = [u + (WANT[n][letter] - u) * p for u, p in zip(under, part)]
        out.append(Shot(mark, number, letters, have))
    for i, (_, mark, letters, n) in enumerate(plan):
        if n:
            old = plan[i - 1][2]
            letter, enters = (letters[n - 1], True) if letters[n - 1] != "-" else (old[n - 1], False)
            kind, long = spoil[1:] if spoil and spoil[0] == n else (EFFECT[n], LONG)
            for step in range(1, long):
                add(mark, letters[:n - 1] + "?" + letters[n:], (n, letter, kind, step, long, enters))
        for _ in range(hold):
            add(mark, letters)
    return out


def self_test():
    """Recordings made up here. The right ones pass, and each with a fault in it is refused."""
    def expect(what, wrong, bad=True):
        must("self-test: %s is %s" % (what, "refused" if bad else "accepted"), bool(wrong) == bad, wrong[:3])
    rows, letters = [("the start", 8, "--------", 0)], ["-"] * 8
    for word, letter in (("take", "a"), ("next of", "q"), ("off", "-")):
        for n in CHANNELS:
            letters[n - 1] = letter
            rows.append(("%s %d" % (word, n), 8, "".join(letters), 0 if EFFECT[n] == "cut" else n))
    good = acted(rows)
    expect("a right recording", walk("x", rows, good)[0], False)
    foreign = Shot(20, 7, "mmmmmmmm", {n: [0] * len(SPOTS[n]) for n in CHANNELS})
    expect("a foreign picture before the first state", walk("x", rows, [foreign] * 40 + good)[0])
    mixed = lambda i, n: good[:i] + [good[i]._replace(letters=good[i].letters[:n - 1] + "?" + good[i].letters[n:])] + good[i + 1:]
    middle = next(i for i, s in enumerate(good) if s.letters[4] == "?")
    expect("channel 2 disturbed while channel 5 plays", walk("x", rows, mixed(middle, 2))[0])
    expect("a channel disturbed between two orders", walk("x", rows, mixed(middle - 5, 2))[0])
    off = next(i for i, s in enumerate(good) if s.letters.startswith("-?q"))
    expect("a channel that is cut off", walk("x", rows, [s for i, s in enumerate(good) if not (i >= off and s.letters.startswith("-?q"))])[0])
    for n, kind, long in ((2, "wipe", LONG), (6, "fade", LONG), (3, "wipe", LONG), (4, "fade", LONG), (5, "fade", LONG), (8, "slide", LONG), (2, "fade", 2 * LONG), (6, "wipe", LONG - 1), (7, "fade", 2 * LONG), (7, "fade", LONG - 2)):
        expect("channel %d with a %s of %d, not a %s of %d," % (n, kind, long, EFFECT[n], LONG), walk("x", rows, acted(rows, 20, (n, kind, long)))[0])
    expect("a movie that leaves out a picture", walk("x", rows, good[:300] + good[301:])[0])
    expect("a recording that ends too early", walk("x", rows, good[:300])[0])

    plain = [Shot(8, s.number, "--------", {}) for s in good]
    two, three = [s._replace(mark=14) for s in good], [s._replace(mark=20, letters="--------") for s in good]
    title = lambda s: s._replace(letters=s.letters[:6] + s.letters[6].replace("q", "a") + s.letters[7:], have={})
    outputs, moves = {1: good, 2: two, 3: three}, {n: walk("x", rows, good)[2] for n in (1, 2)} | {3: {}}
    def grid(every, stop=None):
        ticks = [max(5, min(i, stop or i) // every * every) for i in range(5, len(good))]
        return [[title(good[i]), plain[i], title(two[i]), three[i]] for i in ticks]
    def rates(every):
        return [(i, every, int(every > 1)) for i in range(0, len(good) + 1, 10)]
    expect("a right grid", judge_grid(grid(1), outputs, moves, rates(1))[0], False)
    expect("a grid drawn on one tick in 8, as the daemon says,", judge_grid(grid(8), outputs, moves, rates(8))[0], False)
    expect("a grid drawn on one tick in 8 without a word of it", judge_grid(grid(8), outputs, moves, rates(1))[0])
    expect("a grid drawn on one tick in 8 where the daemon says 4", judge_grid(grid(8), outputs, moves, rates(4))[0])
    end = [[title(good[-1]), plain[-1], title(two[-1]), three[-1]]]
    expect("a grid that shows the first state all the time and then the last", judge_grid([grid(1)[0]] * (len(good) - 6) + end, outputs, moves, rates(8))[0])
    expect("a grid that stands still at the end", judge_grid(grid(8, 400), outputs, moves, rates(8))[0])
    late = [[row[0], old[1], *row[2:]] for row, old in zip(grid(1)[1:], grid(1))]
    expect("a grid whose nested output is one picture ahead of Program", judge_grid(late, outputs, moves, rates(1))[0])
    wrong_card = [[row[0], row[1], row[2]._replace(letters="aaaaaaaa"), row[3]] for row in grid(1)]
    expect("a grid whose output 2 has other overlays than its recording", judge_grid(wrong_card, outputs, moves, rates(1))[0])

    second = array.array("f", (0.125 * math.sin(2 * math.pi * 700 * i / 48000) for i in range(48000)))
    def play(silent=(), other=0.0, long=20):
        out = second * long
        for i in range(len(out)) if other else ():
            out[i] += other * math.sin(2 * math.pi * 1100 * i / 48000)
        for t, share in silent:
            out[t * TICK:t * TICK + int(TICK * share)] = array.array("f", bytes(4 * int(TICK * share)))
        return out
    count = 20 * FPS
    expect("unbroken sound", tones(play(), count, set(), [700], -18)[2], False)
    expect("sound with a hole where the daemon left out a tick", tones(play([(50, 1)]), count, {50}, [700], -18)[2], False)
    expect("a silent tick that the daemon does not know of", tones(play([(50, 1)]), count, set(), [700], -18)[2])
    expect("a broken tick that the daemon does not know of", tones(play([(50, 0.3)]), count, set(), [700], -18)[2])
    expect("a silent tick beside a hole", tones(play([(50, 1), (51, 1)]), count, {50}, [700], -18)[2])
    expect("sound that is silent most of the time", tones(play([(t, 1) for t in range(40, 280)]), count, set(), [700], -18)[2])
    expect("a foreign tone 24 dB below the right one", tones(play(other=0.0075), count, set(), [700], -18)[2])
    expect("sound that ends early", tones(play(long=10), count, set(), [700], -18)[2])
    print("PASS self-test of overlay_outputs", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        run("the self-test", self_test)
    try:
        run("overlay_outputs", main)
    finally:
        lab.end_all()
