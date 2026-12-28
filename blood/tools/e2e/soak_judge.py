"""Judges what soak_driver.py wrote. Prints tables and one verdict for each question; exits 1 if any is FAIL."""
import glob, json, os, re, statistics, subprocess, sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from soak_media import FPS, LENGTH, Sound, codes, offsets

FILES, STEADY = (10, 11), (10, 11, 12, 13)
# The bounds, and why they are what they are.
RSS_PER_HOUR = 40.0      # MiB the daemon may grow in an hour after warm-up: a 24-hour show then stays below 1 GiB more
RSS_SHORT = 60.0         # MiB between the first and the last window of a run too short for a slope
KIDS_PER_HOUR = 80.0     # MiB for all children together; FFmpeg's own pools move by tens of MiB with each reopened input
FDS, THREADS, KIDS = 4, 2, 2   # what the quietest moment of the last window may have more than that of the first
STALL_MS = 500           # the longest the show's clock may stand still: 15 frames, what a viewer calls a freeze
CLOCK_FRAMES = 15        # how far the show may end from wall time
DRIFT_MS, OFFSET_MS = 5.0, 20.0   # sound against picture: first to last window; any single mark of a file. A frame is 33 ms
JOURNAL = 2 << 20        # bytes; the daemon starts a new one at a checkpoint
ZOMBIES = 3              # ended children not yet collected at one time
KILLED = 3.0             # seconds a recording may lack that SIGKILL cut off
CUT = 0.1                # seconds by which sound and pictures may end apart where SIGKILL cut them: some AAC packets
BACK = 30.0              # seconds after a restart by which every output runs and every healthy input plays
GAPS = 0.01              # share of ticks at which an input that nobody disturbs may have no picture ready
LAST = 1.0               # seconds before the end of a received stream that are not judged: SRT drops what is under way when it closes
AGAIN = 0.005            # share of pictures of a file on air that may repeat the one before or skip: 1 in 200
AGREE = (3, 0.05)        # ticks, or share, by which the daemon's count of ticks without a picture may differ from the repeats that the recording shows
UNREAD = 10              # pictures in a row that may not show a file that is on air and stays there


def load(name):
    out = []
    path = work + "/" + name
    if os.path.exists(path):
        for line in open(path):
            try:
                out.append(json.loads(line))
            except ValueError:
                pass
    return out


def verdict(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + detail if detail else ""), flush=True)
    if not good:
        failed.append(name)


def slope(points):
    """Median of the slopes between points far apart (Theil-Sen), per hour. One odd sample does not move it."""
    n = len(points)
    if n < 8:
        return 0.0
    step = max(1, n // 120)
    some = points[::step]
    all_slopes = [(b[1] - a[1]) / (b[0] - a[0]) * 3600 for i, a in enumerate(some) for b in some[i + len(some) // 4:] if b[0] > a[0]]
    return statistics.median(all_slopes) if all_slopes else 0.0


def table(head, rows):
    wide = [max(len(str(r[i])) for r in [head] + rows) for i in range(len(head))]
    for r in [head] + rows:
        print("  " + "  ".join(str(c).rjust(w) for c, w in zip(r, wide)))
    sys.stdout.flush()


def middle(values, digits=0):
    return round(statistics.median(values), digits) if values else "-"


def number(v):
    return 0 if v is None else v


def recorder_row(sample, number):
    for d in ((sample.get("media") or {}).get("destinations") or []):
        if d["kind"] == "recorder" and d["id"] == number:
            return d
    return None


def judge_resources():
    first, head, rows = [], ["window", "daemon MiB", "fds", "threads", "children", "their MiB", "cpu %", "frames", "journal KiB", "replay MiB", "load"], []
    for w, mine in enumerate(windows):
        cpu = "-"
        if len(mine) > 1:
            cpu = round((mine[-1]["daemon"]["cpu"] - mine[0]["daemon"]["cpu"]) / (mine[-1]["at"] - mine[0]["at"]) * 100)
        frames = [s["media"]["frame"] for s in mine if s.get("media")]
        rows.append(["%d-%d min" % (w * span / 60, (w + 1) * span / 60), middle([s["daemon"]["rss"] / 1024 for s in mine]), min((s["daemon"]["fds"] for s in mine), default="-"),
                     min((s["daemon"]["threads"] for s in mine), default="-"), min((len(s["children"]) for s in mine), default="-"),
                     middle([sum(c.get("rss", 0) for c in s["children"].values()) / 1024 for s in mine]), cpu, frames[-1] - frames[0] if len(frames) > 1 else "-",
                     max((sum(v for k, v in s["bundle"].items() if "journal" in k) for s in mine), default=0) // 1024, middle([s["replay_mib"] for s in mine]), middle([s["load"] for s in mine], 1)])
    table(head, rows)
    if brief:
        return print("NOTE too short to say anything about growth")
    for number in range(len(legs)):
        resources_of(number)
    judge_children()


def resources_of(number):
    """One launch by itself: a new process starts small again."""
    mine = [s for s in samples if s.get("leg", 0) == number]
    name = named(number)
    since = mine[0]["at"] if mine else 0
    warm = [s for s in mine if s["at"] >= since + (600 if long_run else span)]
    if len(legs) == 1:
        kept = [w for w in windows[1:] if w]
    else:
        part = max(1, len(warm) // 4)
        kept = [warm[:part], warm[-part:]] if len(warm) >= 24 else []
    if len(kept) < 2 or not warm:
        return print("NOTE this launch was too short to say anything about growth%s" % name) if len(legs) > 1 else verdict("resources", False, "too few samples")
    daemon_slope = slope([(s["at"], s["daemon"]["rss"] / 1024) for s in warm])
    child_slope = slope([(s["at"], sum(c.get("rss", 0) for c in s["children"].values()) / 1024) for s in warm])
    grown = statistics.median(s["daemon"]["rss"] for s in kept[-1]) / 1024 - statistics.median(s["daemon"]["rss"] for s in kept[0]) / 1024
    if long_run:
        verdict("daemon memory is flat" + name, daemon_slope <= RSS_PER_HOUR, "%+.1f MiB/h, allowed %+.0f; first to last window %+.1f MiB" % (daemon_slope, RSS_PER_HOUR, grown))
        verdict("the children's memory is flat" + name, child_slope <= KIDS_PER_HOUR, "%+.1f MiB/h, allowed %+.0f" % (child_slope, KIDS_PER_HOUR))
    else:
        verdict("daemon memory is flat" + name, grown <= RSS_SHORT, "%+.1f MiB from window 2 to %d, allowed %+.0f" % (grown, len(windows), RSS_SHORT))
    for what, bound, of in (("descriptors", FDS, lambda s: s["daemon"]["fds"]), ("threads", THREADS, lambda s: s["daemon"]["threads"]), ("children", KIDS, lambda s: len(s["children"]))):
        a, b = min(map(of, kept[0])), min(map(of, kept[-1]))
        verdict("%s are flat%s" % (what, name), b - a <= bound, "quietest moment %d, then %d; most at once %d" % (a, b, max(map(of, warm))))


def judge_children():
    # A child that ended is a zombie until the daemon asks for its exit. A few may wait; they must not pile up.
    names = {str(r[1]): r[2] for r in load("children.jsonl")}
    waits, longest, most = {}, (0, ""), 0
    for s in samples:
        dead = {p for p, c in s["children"].items() if c.get("zombie")}
        most = max(most, len(dead))
        waits = {p: waits.get(p, s["at"]) for p in dead}
        for p, since in waits.items():
            longest = max(longest, (s["at"] - since, p))
    verdict("ended children do not pile up", most <= ZOMBIES, "at most %d at once, allowed %d; longest seen %.0f s: %s" % (most, ZOMBIES, longest[0], names.get(longest[1], "none")[-160:].strip()))
    biggest = max(sum(v for k, v in s["bundle"].items() if "journal" in k) for s in samples)
    verdict("the journal stays bounded", biggest <= JOURNAL, "at most %d KiB, last %d KiB, allowed %d KiB" % (biggest // 1024, sum(v for k, v in samples[-1]["bundle"].items() if "journal" in k) // 1024, JOURNAL // 1024))


def judge_stages():
    """What each part of a tick costs, by the daemon's own statistics. The slow one is named by these numbers."""
    names = ["show.work_p50", "show.work_p95", "show.work_p99", "show.work_max", "show.media_p99"]
    shares = ["show.used", "cpu.show_thread", "cpu.ffmpeg", "cpu.system"]
    rows, found = [], False
    for w, mine in enumerate(windows):
        pages = [{r["metric"]: r for r in s["stats"]["rows"] if not r.get("subject")} for s in mine if s.get("stats")]
        read = lambda n: [int(p[n]["value"]) for p in pages if p.get(n, {}).get("value") is not None]
        found = found or bool(pages)
        rows.append(["%d-%d min" % (w * span / 60, (w + 1) * span / 60)] + ["%.1f" % (max(v) / 1000 if n in names[2:] else statistics.median(v) / 1000) if v else "-" for n in names for v in [read(n)]]
                    + ["%.0f" % (statistics.median(v) / 10) if v else "-" for n in shares for v in [read(n)]] + [v[-1] - v[0] if len(v) > 1 else "-" for n in ("show.late", "show.skipped") for v in [read(n)]])
    table(["window", "work p50 ms", "p95", "p99", "worst", "media p99", "of the budget %", "show thread %", "ffmpeg %", "machine %", "late", "skipped"], rows)
    verdict("the daemon gives its statistics", found, "budget %.1f ms a tick" % (1000 / FPS))


def judge_clock():
    ticks = [t for t in load("clock.jsonl") if t[2] is not None]
    if len(legs) > 1:
        for number in range(len(legs)):
            clock_of([t for t in ticks if len(t) > 5 and t[5] == number and t[1] < legs[number].get("until", 1e12)], named(number))
    else:
        clock_of(ticks, "")


def clock_of(ticks, name):
    if len(ticks) < 20:
        return verdict("the show's clock runs" + name, False, "too few answers")
    # Two looks at the frame number bound how long it can have stood still between them.
    worst, where, late = 0, 0, 0
    for a, b in zip(ticks, ticks[1:]):
        least = (b[0] - a[1]) * 1000 - (b[2] - a[2] + 1) * 1000 / FPS
        if least > worst:
            worst, where = least, a[0]
        late += least > 100
    slow = max(t[1] - t[0] for t in ticks)
    first, last = ticks[0], ticks[-1]
    off = (last[2] - first[2]) - ((last[0] + last[1]) / 2 - (first[0] + first[1]) / 2) * FPS
    verdict("no stall of the show's clock" + name, worst <= STALL_MS, "longest stand-still %.0f ms at %s, allowed %d; over 100 ms: %d; slowest answer %.0f ms" % (worst, minute(where), STALL_MS, late, slow * 1000))
    verdict("the show keeps wall time" + name, abs(off) <= CLOCK_FRAMES, "%+.1f frames after %.0f min, allowed %d" % (off, (last[0] - first[0]) / 60, CLOCK_FRAMES))


def minute(at):
    return "%d:%04.1f" % divmod(max(0, at - start), 60)


def named(number):
    return " (launch %d of %d)" % (number + 1, len(legs)) if len(legs) > 1 else ""


def said(pattern, number=0):
    return re.findall(pattern, open(work + "/" + legs[number]["log"], errors="replace").read())


def judge_whole():
    files = sorted(glob.glob(work + "/rec/whole*.mp4"), key=os.path.getmtime)
    # The last test, whether the same command starts again after the show, may have begun one more.
    files = files[:len(legs)] if len(files) == len(legs) + 1 and not state.get("same_command") else files
    if len(files) != len(legs):
        return verdict("there is one whole-run recording for every launch", False, " ".join(os.path.basename(f) for f in files) or "none")
    for number, f in enumerate(files):
        judge_take(f, number)


def judge_take(f, number):
    name, killed = named(number), number + 1 < len(legs) and legs[number + 1]["how"] == "SIGKILL"
    mine = [s for s in samples if s.get("leg", 0) == number]
    if len(legs) > 1:
        print("  %s, ended by %s" % (os.path.basename(f), legs[number + 1]["how"] if number + 1 < len(legs) else "the end of the show"))
    try:
        seen = codes(f)
    except RuntimeError as why:
        return verdict("the whole-run recording decodes" + name, False, str(why))
    counted = said(r"recorder 1: (\d+) frames recorded", number)
    lost = said(r"recorder 1: could not keep up: (\d+) pictures repeated, (\d+) of them silent, (\d+) ticks lost", number)
    repeated, silent, gone = map(int, lost[-1]) if lost else (0, 0, 0)
    if killed:
        # Nobody could finish it. What was under way is lost, and nothing before that.
        short = legs[number]["accepted"] - len(seen)
        verdict("a recording cut off by SIGKILL decodes" + name, short <= KILLED * FPS, "%d pictures of %d taken: %.1f s lost, allowed %.0f" % (len(seen), legs[number]["accepted"], short / FPS, KILLED))
    else:
        verdict("the whole-run recording decodes and has every frame" + name, bool(counted) and len(seen) == int(counted[-1]), "%d pictures, the daemon counted %s; repeated %d, silent %d, lost %d" % (
        len(seen), counted[-1] if counted else "nothing", repeated, silent, gone))
    verdict("no tick is missing from the recording" + name, silent == 0 and gone == 0, "silent %d, lost %d" % (silent, gone))
    begun = [s["at"] - recorder_row(s, 1)["accepted"] / FPS for s in mine if recorder_row(s, 1) and recorder_row(s, 1)["accepted"] > 0]
    origin = statistics.median(begun) if begun else start
    takes = [e["at"] for e in events if e["kind"] in ("agent", "code", "remote", "begin")]
    jumps, twice, network, doubles = [], 0, 0, []
    for n in range(1, len(seen)):
        a, b = seen[n - 1], seen[n]
        if a is None or b is None or a[0] != b[0] or b[1] == (a[1] + 1) % LENGTH:
            continue
        if a[0] not in FILES:
            network += a[0] in STEADY
        elif a[1] == b[1]:
            twice += 1
            doubles.append(n)
        else:
            jumps.append((n, a, b))
    listing = ", ".join("%s: %d %d->%d" % (minute(origin + n / FPS), a[0], a[1], b[1]) for n, a, b in jumps[:12])
    verdict("the burnt-in counter of a file on air never jumps" + name, not jumps, "%d jumps %s; %d pictures shown twice (the daemon says %d repeated); steady network sources: %d irregular steps" % (
        len(jumps), listing, twice, repeated, network))
    if doubles:
        near = [min((abs(origin + n / FPS - e["at"]), e.get("method") or e["kind"]) for e in events) for n in doubles[:20]]
        print("  shown twice: " + ", ".join("%s of %d (%.1f s from %s)" % (minute(origin + n / FPS), seen[n][0], gap, what) for n, (gap, what) in zip(doubles, near)))
    judge_counter(seen, number)
    # Where a file is on air and nobody touches the switcher, every picture must be readable.
    ticks = [t for t in load("clock.jsonl") if len(t) > 3 and (len(t) < 6 or t[5] == number)]
    dark, holes = 0, []
    for a, b, c in zip(ticks, ticks[1:], ticks[2:]):
        if a[3] == b[3] == c[3] and b[3] in FILES and c[1] - a[0] < 5:
            lo, hi = int((b[0] - origin) * FPS), int((c[0] - origin) * FPS)
            if not any(b[0] - 5 <= t <= c[1] + 1 for t in takes) and 0 <= lo < hi <= len(seen):
                part = seen[lo:hi]
                missing = sum(1 for p in part if p is None or p[0] != b[3])
                dark += missing
                if missing > UNREAD:
                    holes.append("%s: %d" % (minute(b[0]), missing))
    verdict("a file on air is seen" + name, not holes, "%d unreadable pictures; %s" % (dark, "; ".join(holes[:10]) or "no hole"))
    sound = Sound(f, work + "/whole.pcm")
    marks = offsets(seen, sound)
    length = sound.length / 48000
    sound.close()
    verdict("sound and pictures are equally long" + name, abs(length - len(seen) / FPS) <= (CUT if killed else 0.05), "pictures %.3f s, sound %.3f s" % (len(seen) / FPS, length))
    rows, worst = [], 0
    # A launch may be shorter than the run's windows.
    step = min(span, len(seen) / FPS / 3) if len(legs) > 1 else span
    count = max(1, int(-(-(len(seen) / FPS) // step)))
    parts = {}
    for at, source, ms in marks:
        parts.setdefault(source, {}).setdefault(min(count - 1, int(at / step)), []).append(ms)
    for source in sorted(parts):
        for w in sorted(parts[source]):
            v = sorted(parts[source][w])
            rows.append([source, "%d-%d min" % (w * step / 60, (w + 1) * step / 60), len(v), "%+.2f" % statistics.median(v), "%+.2f" % v[0], "%+.2f" % v[-1]])
    print("  sound against its picture in the whole-run recording, in ms (+ is late)")
    table(["source", "window", "marks", "median", "least", "most"], rows)
    own = [(at, ms) for at, source, ms in marks if source in FILES]
    head, tail = [ms for at, ms in own if at < step], [ms for at, ms in own if at >= len(seen) / FPS - step]
    if brief:
        return print("NOTE too short to say anything about drift")
    if len(head) < 10 or len(tail) < 10:
        return verdict("sound does not drift from the picture" + name, False, "only %d and %d marks" % (len(head), len(tail)))
    drift = statistics.median(tail) - statistics.median(head)
    bad = [(at, ms) for at, ms in own if abs(ms) > OFFSET_MS]
    verdict("sound does not drift from the picture" + name, abs(drift) <= DRIFT_MS, "first %d min %+.2f ms (%d marks), last %d min %+.2f ms (%d marks): drift %+.2f ms, allowed %.0f" % (
        step / 60, statistics.median(head), len(head), step / 60, statistics.median(tail), len(tail), drift, DRIFT_MS))
    verdict("every mark of a file is in sync" + name, len(bad) == 0, "%d of %d beyond %.0f ms: %s" % (len(bad), len(own), OFFSET_MS, ", ".join("%s %+.0f" % (minute(origin + at), ms) for at, ms in bad[:10])))


def judge_counter(seen, number):
    """The daemon's own count of ticks on which an input had no new picture, against the pictures that the recording repeats.
    Both are cut by the show's frame number, wherever one input fills the screen from one look at the daemon to the next."""
    at = [(s["media"]["frame"], s["media"]["frame"] - recorder_row(s, 1)["accepted"]) for s in samples if s.get("leg", 0) == number and s.get("media") and recorder_row(s, 1) and recorder_row(s, 1)["accepted"]]
    looks = [t for t in load("clock.jsonl") if len(t) > 4 and t[2] is not None and t[4] and (len(t) < 6 or t[5] == number)]
    said = {}
    for a, b in zip(looks, looks[1:]):
        # The recorder's first frame; it moves only if the show had to skip one.
        offset = min(at, key=lambda x: abs(x[0] - a[2]))[1] if at else 0
        lo, hi = a[2] - offset, b[2] - offset
        if not 1 <= lo < hi <= len(seen):
            continue
        part = seen[lo - 1:hi]
        if part[0] is None or any(p is None or p[0] != part[0][0] for p in part):
            continue
        who = part[0][0]
        # A replay deck shows the same source's pictures, slowed down on purpose.
        if a[3] != who or b[3] != who:
            continue
        if str(who) not in a[4] or str(who) not in b[4] or b[4][str(who)] < a[4][str(who)]:
            continue
        row = said.setdefault(who, [0, 0, 0, 0])
        row[0] += hi - lo
        row[1] += b[4][str(who)] - a[4][str(who)]
        row[2] += sum(x == y for x, y in zip(part, part[1:]))
    table(["input", "ticks compared", "counted by the daemon", "repeated in the recording"], [[k, *v[:3]] for k, v in sorted(said.items())])
    near = lambda n, m: abs(n - m) <= max(AGREE[0], AGREE[1] * max(n, m))
    # A sender or its decoder may repeat a picture itself, so a network source can only show more than was counted.
    wrong = [k for k, v in said.items() if (k in FILES and not near(v[1], v[2])) or (k in STEADY and k not in FILES and v[1] > v[2] and not near(v[1], v[2]))]
    verdict("the daemon counts the repeats that the recording shows" + named(number), bool(said.keys() & set(FILES)) and not wrong, "allowed: %d ticks or %.0f %%; %s" % (
        AGREE[0], AGREE[1] * 100, "wrong for %s" % wrong if wrong else "%d ticks compared" % sum(v[0] for v in said.values())))
    # The statistics page is what an operator reads. It is at most a second older than the status.
    rows, off, worst = 0, [], {}
    for s in [s for s in samples if s.get("leg", 0) == number]:
        page = {(r["metric"], r.get("subject")): r.get("value") for r in (s.get("stats") or {}).get("rows", [])}
        for f in (s.get("media") or {}).get("inputs", []):
            got, rate = page.get(("input.ticks_without_picture", str(f["input"]))), page.get(("input.ticks_without_picture_rate", str(f["input"])))
            if rate is not None:
                worst[f["input"]] = max(worst.get(f["input"], 0), int(rate) / 10)
            if got is not None and f["input"] in STEADY:
                rows += 1
                off += [(minute(s["at"]), f["input"], int(got), f["underruns"])] if abs(int(got) - f["underruns"]) > 2 * FPS else []
    if not rows:
        return print("NOTE this daemon has no input.ticks_without_picture in its statistics")
    verdict("the statistics page has the same count" + named(number), not off, "%d rows, worst share of any 10 s: %s; %s" % (rows, ", ".join("%s: %.1f %%" % w for w in sorted(worst.items())), off[:5] or "none off by more than two seconds"))


def judge_parts():
    files = sorted(glob.glob(work + "/rec/part*.mp4"))
    starts = [e for e in events if e["kind"] == "remote" and e["words"].startswith("record start 2") and e["code"] == 0]
    rows, whole = [], True
    for f in files:
        try:
            seen, why = codes(f), ""
            r = json.loads(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "json", f], capture_output=True, text=True).stdout)
            long = {s["codec_type"]: float(s["duration"]) for s in r["streams"]}
            if abs(long.get("video", 0) - len(seen) / FPS) > 0.05 or abs(long.get("audio", 0) - long.get("video", 0)) > 0.06:
                why = "lengths differ"
            rows.append([os.path.basename(f), len(seen), "%.2f" % long.get("video", 0), "%.2f" % long.get("audio", 0), why or "whole"])
        except (RuntimeError, ValueError, KeyError) as error:
            why = str(error)
            rows.append([os.path.basename(f), "-", "-", "-", why[:120]])
        whole = whole and not why
    table(["recording", "pictures", "video s", "audio s", ""], rows)
    verdict("every restarted recording is whole", whole and len(starts) <= len(files) <= len(starts) + len(legs) - 1 and len(files) > 1, "%d files for %d starts" % (len(files), len(starts)))


def judge_received():
    rows = load("received.jsonl")
    # A restart may cost each stream one new connection and one cut in sound and picture on either side.
    breaks = len(legs) - 1
    lines = []
    for name in ("srt", "hls"):
        mine = [r for r in rows if r["name"] == name]
        # A try that got nothing is no connection; how long that went on is said below.
        tries = [e["at"] for e in events if e["kind"] == "receiver" and e["name"] == name]
        starts = len({r["piece"].rsplit("-", 1)[0] for r in mine})
        if len(tries) > starts:
            print("NOTE the %s receiver was turned away %d time(s), the last at %s; restarts at %s" % (name.upper(), len(tries) - starts, minute(tries[-1]), ", ".join(minute(a["since"]) for a in legs[1:]) or "none"))
        pictures = sum(r.get("pictures", r["packets"].get("0", 0)) for r in mine)
        gaps, errors = [g for r in mine for g in r["gaps"]], [r["piece"] + " " + r["error"][:100] for r in mine if r["error"]]
        want = state["seconds"] * FPS
        ends = max((r.get("until", 0) for r in mine), default=0)
        gaps = [g for g in gaps if g[1] < ends - LAST]
        lines.append([name, len(mine), starts, pictures, "%.1f %%" % (pictures * 100 / want), len(gaps), len(errors)])
        detail = "; ".join("%s at %.2f s: %+.0f ms" % ("picture" if g[0] == "0" else "sound", g[1], g[2]) for g in gaps[:15])
        verdict("the received %s stream is continuous" % name.upper(), len(gaps) <= 4 * breaks and len(errors) <= breaks and starts <= 1 + breaks and pictures >= want * 0.98 - breaks * BACK * FPS,
                "%d pictures in %d pieces, connected %d time(s), %d PTS gaps %s %s" % (pictures, len(mine), starts, len(gaps), detail, "; ".join(errors[:4])))
        played, again, jumps = (sum(r.get(k, 0) for r in mine) for k in ("file", "again", "jumps"))
        verdict("the %s stream shows files in real time" % name.upper(), played > 0 and again + jumps <= played * AGAIN, "%d pictures of a file: %d shown again, %d jumps, allowed %.1f %%" % (played, again, jumps, AGAIN * 100))
    table(["stream", "pieces", "connections", "pictures", "of the run", "gaps", "broken"], lines)


def judge_operator():
    kinds = {}
    for e in events:
        if e["kind"] in ("agent", "remote", "code"):
            name = e.get("method") or (" ".join(e["words"].split()[:2]) if "words" in e else "code mode")
            row = kinds.setdefault(name, [0, 0, ""])
            row[0] += 1
            if e.get("code"):
                row[1] += 1
                row[2] = re.sub(r"\s+", " ", e.get("error", ""))[:140]
    table(["command", "sent", "refused", "last refusal"], [[k, *v] for k, v in sorted(kinds.items())])
    sent, refused = sum(v[0] for v in kinds.values()), sum(v[1] for v in kinds.values())
    verdict("the operator's commands are taken", sent > 0 and refused <= sent * 0.01, "%d of %d refused, allowed 1 %%" % (refused, sent))
    last = (state.get("last") or {}).get("media") or {}
    kills = sum(e["kind"] == "sender" and e["what"] == "killed" for e in events)
    stops = sum(e["kind"] == "sender" and e["what"] == "stopped" for e in events)
    feeds = [[f["input"], f["kind"], f["state"], f["generation"], f["reconnects"], f["dropped"], f["underruns"], f.get("fault") or "-"] for f in last.get("inputs", [])]
    table(["input", "kind", "state", "generation", "reconnects", "dropped", "gaps", "fault"], feeds)
    faults = [f for f in feeds if f[7] != "-" and f[0] not in (14, 15)]
    back = {f[0]: f for f in feeds}
    verdict("inputs come back", not faults and all(back.get(i, [0, 0, "gone"])[2] == "playing" for i in (12, 13, 14, 15)), "%d kills, %d freezes; faults on other inputs: %d" % (kills, stops, len(faults)))
    ticks = max(1, last.get("frame", 1))
    slow = ["%s: %d of %d" % (i, back[i][6], ticks) for i in STEADY if i in back and back[i][6] > ticks * GAPS]
    verdict("undisturbed inputs always have a picture", not slow, "ticks without one, allowed %.0f %%: %s" % (GAPS * 100, "; ".join(slow) or ", ".join("%s: %d" % (i, back[i][6]) for i in STEADY if i in back)))
    out = [[d["kind"], d["id"], d["state"], d["generation"], d["reconnects"], d["accepted"], d["encoded"], number(d.get("repeated")), number(d.get("silent")), number(d.get("dropped")), number(d.get("queued")), d.get("fault") or "-"] for d in last.get("destinations", [])]
    table(["output", "id", "state", "generation", "reconnects", "accepted", "encoded", "repeated", "silent", "lost", "queued", "fault"], out)
    queue = max((number(d.get("queued")) for s in samples for d in ((s.get("media") or {}).get("destinations") or [])), default=0)
    faulty = {(d["kind"], d["id"], d["fault"]) for s in samples for d in ((s.get("media") or {}).get("destinations") or []) if d.get("fault") and s["at"] > legs[s.get("leg", 0)].get("since", 0) + (BACK if s.get("leg", 0) else 0)}
    verdict("no output faulted", not faulty, "deepest queue %d; %s" % (queue, "; ".join("%s %s: %s" % f for f in sorted(faulty)) or "no fault in any sample"))


def judge_restarts():
    if len(legs) < 2:
        return print("  none in this run")
    rows = [[n + 1, a["how"], a["code"], a["ending"], a["answers"], a.get("settled"), *a["kept"], "yes" if a["recorder_by_itself"] else "no", len(a["left"])] for n, a in enumerate(legs) if n]
    table(["launch", "after", "exit", "s to end", "s to answer", "s to all running", "revision, Program, Preview before", "after", "records by itself", "left behind"], rows)
    verdict("the same command starts every time and brings the show back", all(a["kept"][0] == a["kept"][1] and a.get("settled") is not None and a["settled"] <= BACK for a in legs[1:]), "%d restarts, allowed %.0f s until all runs" % (len(legs) - 1, BACK))
    verdict("SIGTERM ends it cleanly in the middle of the show", all(a["code"] == 0 for a in legs[1:] if a["how"] == "SIGTERM"), "exits %s" % [a["code"] for a in legs[1:] if a["how"] == "SIGTERM"])
    verdict("no launch leaves a process behind", not any(a["left"] for a in legs[1:]), "%s" % [len(a["left"]) for a in legs[1:]])


def judge_end():
    verdict("the show lasted", state.get("alive") is True and not any(e["kind"] in ("floor", "daemon") for e in events), "; ".join(json.dumps(e) for e in events if e["kind"] in ("floor", "daemon")) or "daemon alive at the end")
    verdict("SIGTERM ends it", state.get("stop_code") == 0, "exit %s after %.1f s" % (state.get("stop_code"), state.get("stop_seconds", 0)))
    verdict("nothing is left running", state.get("left") == [], "%s of %d processes" % (len(state.get("left") or []), len(state.get("descendants") or {})))
    a, b = (state.get("last") or {}).get("status") or {}, state.get("again") or {}
    keys = ("revision", "desired_program", "desired_preview")
    verdict("a restart opens the last saved revision", bool(a) and bool(b) and a["revision"] <= b["revision"] <= a["revision"] + 1 and all(a[k] == b[k] for k in keys[1:]) and state.get("again_code") == 0,
            "before %s, after %s; it ended with %s" % ([a.get(k) for k in keys], [b.get(k) for k in keys], state.get("again_code")))
    if state.get("same_command"):
        print("NOTE the same command line does not start a second time, so the restart got a new HLS folder and no recorders | " + state["same_command"])


work = sys.argv[1]
failed = []
state, events, samples = json.load(open(work + "/state.json")), load("events.jsonl"), [s for s in load("samples.jsonl") if s.get("daemon")]
if "fatal" in state or "show" not in state or not samples:
    print("FAIL the soak did not run | " + str(state.get("fatal"))[:3000])
    sys.exit(1)
legs = state.get("legs") or [{"how": "start", "log": "daemon.log"}]
start, long_run, brief = state["show"], state["seconds"] >= 3000, state["seconds"] < 480
span = 600 if long_run else state["seconds"] / 5
samples = [s for s in samples if s["at"] >= start]
windows = [[s for s in samples if start + w * span <= s["at"] < start + (w + 1) * span] for w in range(int(-(-state["seconds"] // span)))]
print("== soak of %.0f min at %s, %s show, seed %d, daemon %s" % (state["seconds"] / 60, state.get("size"), state.get("show_kind", "mixed"), state["seed"], state.get("build", "?")))
if "replay_limit_mib" in state:
    print("   replay limit %d MiB for both cameras" % state["replay_limit_mib"])
for part in (judge_end, judge_restarts, judge_resources, judge_stages, judge_clock, judge_operator, judge_whole, judge_parts, judge_received):
    print("-- " + part.__name__[6:])
    try:
        part()
    except Exception as error:
        verdict(part.__name__[6:], False, "the judge failed: %s: %s" % (type(error).__name__, error))
print("soak: %d check(s) failed%s" % (len(failed), ": " + "; ".join(failed) if failed else ""))
sys.exit(1 if failed else 0)
