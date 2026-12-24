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
GAPS = 0.01              # share of ticks at which an input that nobody disturbs may have no picture ready
LAST = 1.0               # seconds before the end of a received stream that are not judged: SRT drops what is under way when it closes
AGAIN = 0.005            # share of pictures of a file on air that may repeat the one before or skip: 1 in 200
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
    warm = [s for s in samples if s["at"] >= start + (600 if long_run else span) and s.get("daemon")]
    kept = [w for w in windows[1:] if w]
    if len(kept) < 2 or not warm:
        return verdict("resources", False, "too few samples")
    daemon_slope = slope([(s["at"], s["daemon"]["rss"] / 1024) for s in warm])
    child_slope = slope([(s["at"], sum(c.get("rss", 0) for c in s["children"].values()) / 1024) for s in warm])
    grown = statistics.median(s["daemon"]["rss"] for s in kept[-1]) / 1024 - statistics.median(s["daemon"]["rss"] for s in kept[0]) / 1024
    if long_run:
        verdict("daemon memory is flat", daemon_slope <= RSS_PER_HOUR, "%+.1f MiB/h, allowed %+.0f; first to last window %+.1f MiB" % (daemon_slope, RSS_PER_HOUR, grown))
        verdict("the children's memory is flat", child_slope <= KIDS_PER_HOUR, "%+.1f MiB/h, allowed %+.0f" % (child_slope, KIDS_PER_HOUR))
    else:
        verdict("daemon memory is flat", grown <= RSS_SHORT, "%+.1f MiB from window 2 to %d, allowed %+.0f" % (grown, len(windows), RSS_SHORT))
    for name, bound, of in (("descriptors", FDS, lambda s: s["daemon"]["fds"]), ("threads", THREADS, lambda s: s["daemon"]["threads"]), ("children", KIDS, lambda s: len(s["children"]))):
        a, b = min(map(of, kept[0])), min(map(of, kept[-1]))
        verdict("%s are flat" % name, b - a <= bound, "quietest moment %d, then %d; most at once %d" % (a, b, max(map(of, warm))))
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


def judge_clock():
    ticks = [t for t in load("clock.jsonl") if t[2] is not None]
    if len(ticks) < 20:
        return verdict("the show's clock runs", False, "too few answers")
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
    verdict("no stall of the show's clock", worst <= STALL_MS, "longest stand-still %.0f ms at %s, allowed %d; over 100 ms: %d; slowest answer %.0f ms" % (worst, minute(where), STALL_MS, late, slow * 1000))
    verdict("the show keeps wall time", abs(off) <= CLOCK_FRAMES, "%+.1f frames after %.0f min, allowed %d" % (off, (last[0] - first[0]) / 60, CLOCK_FRAMES))


def minute(at):
    return "%d:%04.1f" % divmod(max(0, at - start), 60)


def said(pattern):
    return re.findall(pattern, open(work + "/daemon.log", errors="replace").read())


def judge_whole():
    files = [f for f in sorted(glob.glob(work + "/rec/whole*.mp4"))]
    if len(files) != 1:
        return verdict("the whole-run recording is one file", False, " ".join(os.path.basename(f) for f in files) or "none")
    try:
        seen = codes(files[0])
    except RuntimeError as why:
        return verdict("the whole-run recording decodes", False, str(why))
    counted = said(r"recorder 1: (\d+) frames recorded")
    lost = said(r"recorder 1: could not keep up: (\d+) pictures repeated, (\d+) of them silent, (\d+) ticks lost")
    repeated, silent, gone = map(int, lost[-1]) if lost else (0, 0, 0)
    verdict("the whole-run recording decodes and has every frame", bool(counted) and len(seen) == int(counted[-1]), "%d pictures, the daemon counted %s; repeated %d, silent %d, lost %d" % (
        len(seen), counted[-1] if counted else "nothing", repeated, silent, gone))
    verdict("no tick is missing from the recording", silent == 0 and gone == 0, "silent %d, lost %d" % (silent, gone))
    begun = [s["at"] - recorder_row(s, 1)["accepted"] / FPS for s in samples if recorder_row(s, 1) and recorder_row(s, 1)["accepted"] > 0]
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
    verdict("the burnt-in counter of a file on air never jumps", not jumps, "%d jumps %s; %d pictures shown twice (the daemon says %d repeated); steady network sources: %d irregular steps" % (
        len(jumps), listing, twice, repeated, network))
    if doubles:
        near = [min((abs(origin + n / FPS - e["at"]), e.get("method") or e["kind"]) for e in events) for n in doubles[:20]]
        print("  shown twice: " + ", ".join("%s of %d (%.1f s from %s)" % (minute(origin + n / FPS), seen[n][0], gap, what) for n, (gap, what) in zip(doubles, near)))
    # Where a file is on air and nobody touches the switcher, every picture must be readable.
    ticks = [t for t in load("clock.jsonl") if len(t) > 3]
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
    verdict("a file on air is seen", not holes, "%d unreadable pictures; %s" % (dark, "; ".join(holes[:10]) or "no hole"))
    sound = Sound(files[0], work + "/whole.pcm")
    marks = offsets(seen, sound)
    length = sound.length / 48000
    sound.close()
    verdict("sound and pictures are equally long", abs(length - len(seen) / FPS) <= 0.05, "pictures %.3f s, sound %.3f s" % (len(seen) / FPS, length))
    rows, worst = [], 0
    count = max(1, int(-(-(len(seen) / FPS) // span)))
    parts = {}
    for at, source, ms in marks:
        parts.setdefault(source, {}).setdefault(min(count - 1, int(at / span)), []).append(ms)
    for source in sorted(parts):
        for w in sorted(parts[source]):
            v = sorted(parts[source][w])
            rows.append([source, "%d-%d min" % (w * span / 60, (w + 1) * span / 60), len(v), "%+.2f" % statistics.median(v), "%+.2f" % v[0], "%+.2f" % v[-1]])
    print("  sound against its picture in the whole-run recording, in ms (+ is late)")
    table(["source", "window", "marks", "median", "least", "most"], rows)
    own = [(at, ms) for at, source, ms in marks if source in FILES]
    head, tail = [ms for at, ms in own if at < span], [ms for at, ms in own if at >= len(seen) / FPS - span]
    if len(head) < 10 or len(tail) < 10:
        return verdict("sound does not drift from the picture", False, "only %d and %d marks" % (len(head), len(tail)))
    drift = statistics.median(tail) - statistics.median(head)
    bad = [(at, ms) for at, ms in own if abs(ms) > OFFSET_MS]
    verdict("sound does not drift from the picture", abs(drift) <= DRIFT_MS, "first %d min %+.2f ms (%d marks), last %d min %+.2f ms (%d marks): drift %+.2f ms, allowed %.0f" % (
        span / 60, statistics.median(head), len(head), span / 60, statistics.median(tail), len(tail), drift, DRIFT_MS))
    verdict("every mark of a file is in sync", len(bad) == 0, "%d of %d beyond %.0f ms: %s" % (len(bad), len(own), OFFSET_MS, ", ".join("%s %+.0f" % (minute(origin + at), ms) for at, ms in bad[:10])))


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
    verdict("every restarted recording is whole", whole and len(files) == len(starts) and len(files) > 1, "%d files for %d starts" % (len(files), len(starts)))


def judge_received():
    rows = load("received.jsonl")
    lines = []
    for name in ("srt", "hls"):
        mine = [r for r in rows if r["name"] == name]
        starts = sum(e["kind"] == "receiver" and e["name"] == name for e in events)
        pictures = sum(r.get("pictures", r["packets"].get("0", 0)) for r in mine)
        gaps, errors = [g for r in mine for g in r["gaps"]], [r["piece"] + " " + r["error"][:100] for r in mine if r["error"]]
        want = state["seconds"] * FPS
        ends = max((r.get("until", 0) for r in mine), default=0)
        gaps = [g for g in gaps if g[1] < ends - LAST]
        lines.append([name, len(mine), starts, pictures, "%.1f %%" % (pictures * 100 / want), len(gaps), len(errors)])
        detail = "; ".join("%s at %.2f s: %+.0f ms" % ("picture" if g[0] == "0" else "sound", g[1], g[2]) for g in gaps[:15])
        verdict("the received %s stream is continuous" % name.upper(), not gaps and not errors and starts == 1 and pictures >= want * 0.98,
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
    faulty = {(d["kind"], d["id"], d["fault"]) for s in samples for d in ((s.get("media") or {}).get("destinations") or []) if d.get("fault")}
    verdict("no output faulted", not faulty, "deepest queue %d; %s" % (queue, "; ".join("%s %s: %s" % f for f in sorted(faulty)) or "no fault in any sample"))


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
start, long_run = state["show"], state["seconds"] >= 3000
span = 600 if long_run else state["seconds"] / 5
samples = [s for s in samples if s["at"] >= start]
windows = [[s for s in samples if start + w * span <= s["at"] < start + (w + 1) * span] for w in range(int(-(-state["seconds"] // span)))]
print("== soak of %.0f min at %s, seed %d, daemon %s" % (state["seconds"] / 60, state.get("size"), state["seed"], state.get("build", "?")))
for part in (judge_end, judge_resources, judge_clock, judge_operator, judge_whole, judge_parts, judge_received):
    print("-- " + part.__name__[6:])
    try:
        part()
    except Exception as error:
        verdict(part.__name__[6:], False, "the judge failed: %s: %s" % (type(error).__name__, error))
print("soak: %d check(s) failed%s" % (len(failed), ": " + "; ".join(failed) if failed else ""))
sys.exit(1 if failed else 0)
