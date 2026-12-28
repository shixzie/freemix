"""stream_blocked.sh WORK MEDIAMTX CERTS. Five streams and the recording run, and one receiver stops reading.
The daemon's own frame times with and without it say what that costs the show."""
import json, os, secrets, subprocess, sys, time
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import stream_lab as lab
from stream_show import BIN, Show, target

WORK, MTX, CERTS = sys.argv[1:4]
SECONDS = int(os.environ.get("STREAM_SECONDS", "40"))
WIDE = os.environ.get("STREAM_SIZE", "1280x720")
MOST_MS = float(os.environ.get("STREAM_BLOCKED_MS", "1"))
FAILED = []
TIMINGS = ("work_p50", "work_p99", "media_p99")


def check(name, good, detail=""):
    print("  %s %s%s" % ("ok  " if good else "FAIL", name, " | " + str(detail)[:600] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def stats(show):
    r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % show.control, "stats", "--json"], capture_output=True, text=True, timeout=60,
                       env=dict(show.env, FREEMIX_CONTROL_TOKEN=show.token), check=True)
    return timings(json.loads(r.stdout)["rows"])


def timings(rows):
    values = {row["metric"]: row.get("value") for row in rows if row["metric"].startswith("show.")}
    for field in (*TIMINGS, "budget", "late", "skipped"):
        value = values.get("show." + field)
        if type(value) is not int or value < 0 or (field == "budget" and not value):
            raise RuntimeError("missing or invalid show statistic " + field)
    return values


def measure(show, name, seconds):
    """The daemon's percentiles look back over its last frames, so the first ones of a phase are left out."""
    begin, rows, fifth = time.monotonic(), [], []
    first = stats(show)
    while time.monotonic() - begin < seconds:
        time.sleep(2)
        fifth.append(show.state(5))
        if time.monotonic() - begin >= min(12, seconds / 2):
            rows.append(stats(show))
    last = rows[-1]
    out = {k: sorted(r["show." + k] for r in rows)[len(rows) // 2] / 1000 for k in TIMINGS}
    out.update(late=last["show.late"] - first["show.late"], skipped=last["show.skipped"] - first["show.skipped"])
    out.update(peak=max(d["queued"] for d in fifth), reconnects=max(d["reconnects"] for d in fifth),
               states=list(dict.fromkeys(d["state"] for d in fifth)))
    print("  %-24s work p50 %.2f p99 %.2f ms, media i/o p99 %.2f ms, of %.1f, late %d, skipped %d, fifth queue peak %d, %s" % (
        name, out["work_p50"], out["work_p99"], out["media_p99"], last["show.budget"] / 1000,
        out["late"], out["skipped"], out["peak"], ", ".join(out["states"])), flush=True)
    return out


clip, size = WORK + "/clip.mp4", tuple(int(n) for n in WIDE.split("x"))
lab.media.make_clip(clip, 7, 7680)
keys = [secrets.token_hex(8) for _ in range(5)]
good = lab.MediaMtx(WORK, MTX, keys[:4], [], CERTS + "/good").start()
bad = lab.MediaMtx(WORK, MTX, keys[4:], [], CERTS + "/good", name="blocked").start()
try:
    show = Show(WORK + "/show", [target(n + 1, "Rtmp", "rtmp://127.0.0.1:%d/live" % (bad if n == 4 else good).rtmp, k) for n, k in enumerate(keys)], clip, keys, size=size)
    show.start(1, 2, 3, 4, 5)
    check("five streams are live beside the recording", all(show.live(n) for n in range(1, 6)))
    time.sleep(3)
    calm = measure(show, "all receivers read", SECONDS)
    bad.freeze()
    held = measure(show, "one stopped reading", SECONDS)
    ends = {n: show.state(n) for n in range(1, 5)}
    show.stop(1, 2, 3, 4, 5)
    show.off(1, 2, 3, 4)
    show.end()
    good.end()
    bad.end()
    program = show.program()
    more = {k: held[k] - calm[k] for k in TIMINGS}
    check("the fifth receiver stayed live before the freeze", calm["states"] == ["live"] and calm["reconnects"] == 0)
    check("the fifth receiver built a backlog and stalled or retried",
          held["peak"] > 1 and ("congested" in held["states"] or held["reconnects"] > calm["reconnects"]))
    check("the show thread pays at most %.1f ms for the blocked receiver" % MOST_MS, max(more.values()) <= MOST_MS, ", ".join("%s %+.2f ms" % x for x in more.items()))
    check("no tick was late or skipped because of it", held["late"] <= calm["late"] and held["skipped"] <= calm["skipped"])
    frames = 2 * SECONDS * 30
    check("Program covers both phases in order", program.count >= frames and program.repeated == program.missing == program.back == 0, program.says())
    check("the four others never noticed", all(d["state"] == "live" and d["reconnects"] == d["dropped"] == d["repeated"] == 0 for d in ends.values()))
    takes = [lab.Take(f).beside(program) for f in good.takes()]
    check("and their recordings are whole and in sync across both phases",
          len(takes) == 4 and all(t.whole() and t.count >= frames and t.in_sync() for t in takes),
          "; ".join(t.says() for t in takes))
finally:
    lab.end_all()
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:2000])
sys.exit(1 if FAILED else 0)
