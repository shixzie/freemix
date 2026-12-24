"""Files of ltcgen read by FreeMix, and files of FreeMix read by ltcdump."""
import array, os, random, re, subprocess, sys, wave

BIN, WORK, TOOLS = os.environ["FM_BIN"], os.environ["FM_WORK"], os.environ["LTC_TOOLS"]
PROBE = BIN + "/freemix-ltc-probe"
bad = 0


def check(what, ok, more=""):
    global bad
    bad += not ok
    print(("PASS " if ok else "FAIL ") + what + (" | %s" % (more,) if more != "" else ""), flush=True)


def run(*args):
    r = subprocess.run([str(a) for a in args], capture_output=True, text=True)
    if r.returncode:
        sys.exit("FAIL %s: %s" % (args[:3], (r.stdout + r.stderr)[-600:]))
    return r.stdout


def label(n, count, drop):
    if drop:
        ten, rest = divmod(n, 17982)
        n += 18 * ten + (0 if rest < 1800 else 2 * ((rest - 1800) // 1798 + 1))
    return "%02d:%02d:%02d%s%02d" % (n // count // 3600 % 24, n // count // 60 % 60, n // count % 60, ";" if drop else ":", n % count)


def number(text, count, drop):
    h, m, s, f = (int(x) for x in re.split("[:;.]", text))
    minutes = h * 60 + m
    return (minutes * 60 + s) * count + f - (2 * (minutes - minutes // 10) if drop else 0)


def ours(path):
    return [(a, int(b), int(c), d) for a, b, c, d in (x.split() for x in run(PROBE, "read", path).splitlines())]


def theirs(path, num, den):
    """What ltcdump reads: label, first sample, user bits. It says DISCONTINUITY before the first frame of any file."""
    dump = run(TOOLS + "/ltcdump", "-f", "%d/%d" % (num, den), path).splitlines()
    rows = [re.match(r"([0-9a-fA-F]{8})\s+(\d\d:\d\d:\d\d[:;.]\d\d)\s*\|\s*(\d+)\s+(\d+)", x) for x in dump]
    rows = [(r.group(2).replace(".", ";"), int(r.group(3)), r.group(1).lower()) for r in rows if r]
    return rows, sum(1 for x in dump[2:] if x.startswith("#"))


def judge(what, rows, truth, place, slack, lose=0, reverse=False):
    """Every label that ltcdump read in the untouched file, in order; `place` moves its first sample to where it is here."""
    want = truth[::-1] if reverse else truth
    got = [r[0] for r in rows]
    names = [r[0] for r in want]
    lost = len(names) - len(got)
    shift = next((k for k in range(0, max(lost, 0) + 1) if got == names[k:k + len(got)]), None)
    marked = all(r[3] == ("R" if reverse else "F") for r in rows)
    off = max((abs(r[1] - place(w[1])) for r, w in zip(rows, want[shift:])), default=0) if shift is not None else -1
    check(what, shift is not None and 0 <= lost <= lose and marked and off <= slack,
          "%d of %d frames%s, at most %.1f samples from ltcdump's place" % (len(got), len(names), "" if shift is not None else ", not in order", off))


def ffmpeg(src, dst, graph, rate):
    run("ffmpeg", "-v", "error", "-y", "-i", src, "-af", graph, "-ar", rate, "-c:a", "pcm_s16le", dst)


def rewrite(src, dst, change):
    with wave.open(src) as w:
        p, data = w.getparams(), array.array("h", w.readframes(w.getnframes()))
    with wave.open(dst, "wb") as w:
        w.setparams(p)
        w.writeframes(array.array("h", (max(-32768, min(32767, int(change(i, x)))) for i, x in enumerate(data))).tobytes())


RATES = [("24/1", 24, 1, 24, False), ("25/1", 25, 1, 25, False), ("30/1", 30, 1, 30, False),
         ("30000/1001df", 30000, 1001, 30, True), ("30000/1001ndf", 30000, 1001, 30, False)]
random.seed(7)
for name, num, den, count, drop in RATES:
    tag = name.replace("/", "_")
    spacing = 48000 * den / num
    truth = {}
    for rate in (44100, 48000, 96000):
        src = "%s/g_%s_%d.wav" % (WORK, tag, rate)
        # Over a tenth minute and the next: drop-frame skips in the second only.
        run(TOOLS + "/ltcgen", "-f", name, "-s", rate, "-t", "00:09:50:00", "-l", "00:01:20:00", src)
        truth[rate], _ = theirs(src, num, den)
        judge("ltcgen %s at %d Hz" % (name, rate), ours(src), truth[rate], lambda x: x, 3 * rate / 44100, 0)
    ns = [number(r[0], count, drop) for r in truth[48000]]
    check("  ltcdump's own reading is without a gap", all(b == a + 1 for a, b in zip(ns, ns[1:])) and len(ns) > 79 * count, len(ns))
    src, dst = "%s/g_%s_48000.wav" % (WORK, tag), WORK + "/changed.wav"
    with wave.open(src) as w:
        length = w.getnframes()
        data = array.array("h", w.readframes(length))
    rms = (sum(x * x for x in data) / len(data)) ** 0.5
    ffmpeg("%s/g_%s_44100.wav" % (WORK, tag), dst, "aresample=48000", 48000)
    judge("  resampled from 44100 to 48000 Hz", ours(dst), truth[44100], lambda x: x * 48000 / 44100, 4)
    rewrite(src, dst, lambda i, x: x if i // 48000 % 4 < 2 else x / 3.98)
    judge("  12 dB down and up again every two seconds", ours(dst), truth[48000], lambda x: x, 3)
    for below in (26, 20):
        rewrite(src, dst, lambda i, x: x + random.gauss(0, rms * 10 ** (-below / 20)))
        judge("  with white noise %d dB below it" % below, ours(dst), truth[48000], lambda x: x, 5)
    for speed in (0.8, 0.9, 1.1, 1.25):
        ffmpeg(src, dst, "asetrate=%d,aresample=48000" % round(48000 * speed), 48000)
        judge("  at %d %% speed" % round(speed * 100), ours(dst), truth[48000], lambda x: x / speed, 4, 0 if 0.9 <= speed <= 1.1 else 1)
    ffmpeg(src, dst, "areverse", 48000)
    # The first bits of the last frame have no step before them, so one frame may go.
    judge("  backwards", ours(dst), truth[48000], lambda x: length - x - spacing, 4, 1, reverse=True)

for name, num, den, count, drop in RATES:
    out = WORK + "/ours.wav"
    first, frames = number("23:55:00:02", count, drop), 600 * num // den  # ten minutes, over midnight
    for rate in (48000, 44100) if count == 25 else (48000,):
        run(PROBE, "write", out, rate, num, den, "df" if drop else "ndf", first, frames, 0x12345678)
        day = 2589408 if drop else 86400 * count
        want = [label((first + i) % day, count, drop) for i in range(frames)]
        rows, gaps = theirs(out, num, den)
        got = [r[0] for r in rows]
        words = sorted({r[2] for r in rows})
        # ltcdump cannot see the end of the last frame: nothing follows it.
        check("ltcdump reads ten minutes of ours at %s, %d Hz" % (name, rate), got == want[:len(got)] and len(want) - len(got) <= 1 and gaps == 0 and words == ["12345678"],
              "%d of %d frames, %d gaps, user bits %s, %s to %s" % (len(got), len(want), gaps, words[:3], got[0], got[-1]))
print("PASS ltc_files" if not bad else "FAIL %d check(s)" % bad)
sys.exit(bool(bad))
