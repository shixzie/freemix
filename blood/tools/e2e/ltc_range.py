"""The table of ltc_range.sh.

Each case bends one signal of ltcgen: sample n of the case is the place p(n) of the original, so what a frame that is
read at n has to say is known from ltcdump's reading of the original. "Read" counts whole frames in the case, "wrong"
those with another label than the one there. A wrong frame that the next one confirms would move the house time."""
import array, bisect, math, os, random, re, subprocess, sys, wave

BIN, WORK, TOOLS = os.environ["FM_BIN"], os.environ["FM_WORK"], os.environ["LTC_TOOLS"]
SHOW = "all" in sys.argv[1:]
bad = []


def run(*args):
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True)
    if r.returncode:
        sys.exit("FAIL %s: %s" % (args[:3], (r.stdout + r.stderr)[-600:]))
    return r.stdout


def load(path):
    with wave.open(path) as w:
        return array.array("h", w.readframes(w.getnframes())), w.getframerate()


def save(path, data, rate):
    with wave.open(path, "wb") as w:
        w.setparams((1, 2, rate, 0, "NONE", ""))
        w.writeframes(array.array("h", [max(-32768, min(32767, round(x))) for x in data]).tobytes())


class Source:
    """ltcgen's sound at 192 kHz, so that a bent copy is not limited by its samples."""

    def __init__(self, name, num, den, seconds):
        self.path = "%s/src_%s.wav" % (WORK, name.replace("/", "_"))
        run(TOOLS + "/ltcgen", "-f", name, "-s", 192000, "-t", "10:00:00:00", "-l", "00:00:%02d:00" % seconds, self.path)
        self.data, self.rate = load(self.path)
        dump = run(TOOLS + "/ltcdump", "-f", "%d/%d" % (num, den), self.path).splitlines()
        rows = [re.match(r"[0-9a-fA-F]{8}\s+(\d\d:\d\d:\d\d[:;.]\d\d)\s*\|\s*(\d+)", x) for x in dump]
        self.truth = [(int(r.group(2)), r.group(1).replace(".", ";")) for r in rows if r]
        self.starts = [t[0] for t in self.truth]
        self.frame = self.rate * den / num
        self.peak = max(abs(x) for x in self.data)


def bent(source, speed, seconds, rate, begin=None):
    """Samples and their places. `speed` is a function of the time; 1 is forwards at its own speed."""
    p = begin if begin is not None else (0.0 if speed(0) >= 0 else len(source.data) - 2.0)
    out, places, d = [], [], source.data
    # A real machine's sound has no more than half its sample rate: average over the samples it passes.
    for n in range(int(seconds * rate)):
        step = speed(n / rate) * source.rate / rate
        if not 0 <= p < len(d) - 1:
            break
        width = max(1, int(abs(step) / 1.0))
        i = int(p)
        if width == 1:
            out.append(d[i] + (d[i + 1] - d[i]) * (p - i))
        else:
            lo = max(0, i - width // 2)
            part = d[lo:lo + width]
            out.append(sum(part) / len(part))
        places.append(p)
        p += step
    return out, places


def judge(name, source, data, places, rate, least, first=6, note=""):
    path = WORK + "/case.wav"
    save(path, data, rate)
    rows = [x.split() for x in run(BIN + "/freemix-ltc-probe", "read", path).splitlines()]
    # A shuttled case passes some of them twice, so how far it went counts.
    whole = int(sum(abs(b - a) for a, b in zip(places, places[1:])) / source.frame)
    wrong, early = 0, None
    marks = []
    for label, start, _, way in rows:
        n = max(0, min(int(start), len(places) - 1))
        # Its earlier end: backwards that is the end of the frame.
        p = places[n] if way == "F" else places[n] - source.frame
        k = min(range(max(0, bisect.bisect(source.starts, p) - 2), min(len(source.starts), bisect.bisect(source.starts, p) + 2)), key=lambda k: abs(source.starts[k] - p))
        good = source.truth[k][1] == label and abs(source.starts[k] - p) < source.frame * 0.1
        marks.append((n, good, label, way))
        if good:
            if early is None:
                early = n / rate
        else:
            wrong += 1
    seen = len(marks) - wrong
    share = seen / whole if whole else 0
    confirmed = sum(1 for a, b in zip(marks, marks[1:]) if not a[1] and not b[1])
    ok = share >= least and wrong == 0 and confirmed == 0
    if not ok:
        bad.append(name)
    print("%s %-44s %4d of %4d frames %5.1f %%  wrong %d  first after %s%s" % ("ok  " if ok else "LOW ", name, seen, whole, 100 * share, wrong, "%.2f s" % early if early is not None else "never", note), flush=True)
    return share


random.seed(11)
src = Source("25/1", 25, 1, 40)
CASES = []
for percent in (25, 33, 50, 70, 80, 90, 100, 110, 125, 150, 200, 300, 400):
    for way in (1, -1):
        v = way * percent / 100
        data, places = bent(src, lambda t: v, 8, 48000)
        judge("48 kHz, %d %% %s" % (percent, "forwards" if way > 0 else "backwards"), src, data, places, 48000, 0.97)
for rate in (8000, 11025, 16000, 44100, 96000):
    for percent in (50, 100, 200, 400):
        # Two steps to a bit: a fourth of the sample rate is all that sound has room for with a margin.
        possible = 2000 * percent / 100 * 2 * 1.5 <= rate
        for way in (1, -1):
            v = way * percent / 100
            data, places = bent(src, lambda t: v, 6, rate)
            if possible:
                judge("%d Hz, %d %%" % (rate, way * percent), src, data, places, rate, 0.95)
            elif SHOW:
                judge("%d Hz, %d %%" % (rate, way * percent), src, data, places, rate, 0)
for name, wow, flutter in (("wow 0.5 Hz by 5 %", 0.05, 0), ("flutter 10 Hz by 2 %", 0, 0.02), ("both", 0.05, 0.02), ("wow 0.5 Hz by 20 %", 0.2, 0), ("flutter 25 Hz by 5 %", 0, 0.05)):
    fast = 25 if "25" in name else 10
    for way in (1, -1):
        data, places = bent(src, lambda t: way * (1 + wow * math.sin(math.pi * t) + flutter * math.sin(2 * math.pi * fast * t)), 12, 48000)
        judge("%s, %s" % (name, "forwards" if way > 0 else "backwards"), src, data, places, 48000, 0.97)
plain, places = bent(src, lambda t: 1.0, 8, 48000)
back, back_places = bent(src, lambda t: -1.0, 8, 48000)
unit = [x / src.peak for x in plain]
for db in (0, -6, -12, -20, -30, -40, -46):
    judge("level %d dBFS" % db, src, [x * 32767 * 10 ** (db / 20) for x in unit], places, 48000, 0.97)
judge("polarity turned over", src, [-x for x in plain], places, 48000, 0.97)
for off in (0.25, 0.5, -0.5):
    judge("offset %+.2f under a level of -12 dBFS" % off, src, [32767 * (off + 0.25 * x) for x in unit], places, 48000, 0.97)
judge("offset that comes at 4 s", src, [32767 * (0.25 * x + (0.4 if n > 192000 else 0)) for n, x in enumerate(unit)], places, 48000, 0.96)
for hum in (50, 60):
    for db in (-12, 0, 6):
        a = 10 ** (db / 20)
        judge("hum of %d Hz, %+d dB to the signal" % (hum, db), src, [32767 * 0.3 * (x + a * math.sin(2 * math.pi * hum * n / 48000)) for n, x in enumerate(unit)], places, 48000, 0.97)
for times in (2, 10, 100):
    judge("clipped, %d times too loud" % times, src, [max(-32767, min(32767, x * 32767 * times)) for x in unit], places, 48000, 0.97)
for db in (26, 20, 14, 10, 6):
    rms = (sum(x * x for x in unit) / len(unit)) ** 0.5
    judge("white noise %d dB below" % db, src, [16000 * (x + random.gauss(0, rms * 10 ** (-db / 20))) for x in unit], places, 48000, 0.97 if db >= 10 else 0.9)
# The same noise on another speed and on an old tape. A click is one sample, three times too loud, 48 of them a second.
for name, speed in (("50 %", lambda t: 0.5), ("300 %", lambda t: 3.0), ("wow 5 % and flutter 2 %", lambda t: 1 + 0.05 * math.sin(math.pi * t) + 0.02 * math.sin(20 * math.pi * t))):
    data, there = bent(src, speed, 8, 48000)
    rms = (sum(x * x for x in data) / len(data)) ** 0.5
    judge("white noise 10 dB below, %s" % name, src, [16000 / src.peak * (x + random.gauss(0, rms * 10 ** -0.5)) for x in data], there, 48000, 0.95)
judge("clicks", src, [8000 * (x + (random.choice((-3, 3)) if random.random() < 0.001 else 0)) for x in unit], places, 48000, 0.95)
# What a narrow line or a small loudspeaker leaves of it.
for graph, name in (("lowpass=f=4000", "low-pass 4 kHz"), ("lowpass=f=2500", "low-pass 2.5 kHz"), ("highpass=f=300", "high-pass 300 Hz"), ("highpass=f=1000", "high-pass 1 kHz")):
    save(WORK + "/in.wav", [x * 16000 for x in unit], 48000)
    run("ffmpeg", "-v", "error", "-y", "-i", WORK + "/in.wav", "-af", graph, "-ar", 48000, "-c:a", "pcm_s16le", WORK + "/out.wav")
    judge(name, src, load(WORK + "/out.wav")[0], places, 48000, 0.97)
# A shuttle wheel: from standing to four times and back through zero to four times backwards, slowly and fast.
for period in (16, 8, 4):
    data, places = bent(src, lambda t: 4 * math.sin(2 * math.pi * t / period), period * 0.999, 48000, begin=float(src.frame * 3))
    judge("shuttle 0, +400, 0, -400 %% in %d s" % period, src, data, places, 48000, 0)
for change in (4.0, 0.25, -1.0, -4.0):
    data, places = bent(src, lambda t: 1.0 if t < 3 else change, 6, 48000, begin=float(src.frame * 200))
    judge("100 %% to %d %% at once" % (change * 100), src, data, places, 48000, 0)
for name, num, den in (("24/1", 24, 1), ("30/1", 30, 1), ("30000/1001df", 30000, 1001)):
    other = Source(name, num, den, 20)
    for percent in (-400, -100, 25, 400):
        data, places = bent(other, lambda t: percent / 100, 5, 48000)
        judge("ltcgen %s at %d %%" % (name, percent), other, data, places, 48000, 0.95)
print("PASS ltc_range" if not bad else "FAIL %d case(s): %s" % (len(bad), "; ".join(bad)))
sys.exit(bool(bad))
