"""output_stop.sh WORK. One stop for four outputs, one of which hangs."""
import json, os, shutil, subprocess, sys, time
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
WORK = os.path.abspath(sys.argv[1])
OTHERS_S, HUNG_S = float(os.environ.get("STOP_OTHERS_S", "3.9")), float(os.environ.get("STOP_HUNG_S", "19"))
# The drain of an encoder and what it gets after SIGTERM: it may not be killed sooner.
DRAIN_S = 16
MARK = "98765.%d" % os.getpid()
FAILED = []

os.makedirs(WORK + "/bin")
with open(WORK + "/bin/ffmpeg", "w") as f:
    f.write("#!/bin/sh\ncase \"$PWD\" in\n*/web2) trap '' TERM INT HUP; sleep %s & %s \"$@\"; wait ;;\n*) exec %s \"$@\" ;;\nesac\n" % ((MARK,) + (shutil.which("ffmpeg"),) * 2))
os.chmod(WORK + "/bin/ffmpeg", 0o755)
import stream_lab as lab
from stream_show import BIN, Show, target


def check(name, good, detail=""):
    print("  %s %s%s" % ("ok  " if good else "FAIL", name, " | " + str(detail)[:600] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def mine():
    """The processes that name this run's directory or the hung one's helper."""
    out = []
    for name in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open("/proc/%s/cmdline" % name, "rb") as f:
                args = f.read().decode("utf-8", "replace").replace("\0", " ")
        except OSError:
            continue
        if int(name) != os.getpid() and (MARK in args or WORK + "/" in args):
            out.append(args.strip()[:200])
    return out


def ticks(show):
    r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % show.control, "stats", "--json"], capture_output=True, text=True, timeout=60,
                       env=dict(show.env, FREEMIX_CONTROL_TOKEN=show.token), check=True)
    rows = {row["metric"]: row.get("value") for row in json.loads(r.stdout)["rows"]}
    return rows["show.late"], rows["show.skipped"]


clip = WORK + "/clip.mp4"
lab.media.make_clip(clip, 7, 1800)
try:
    # The daemon finds the stand-in, and this script goes on with the real one.
    path = os.environ["PATH"]
    os.environ["PATH"] = WORK + "/bin:" + path
    show = Show(WORK + "/show", [target(n, "Hls", "hls://%s/web%d" % (WORK, n), None) for n in (1, 2, 3)], clip, [], size=(640, 360))
    os.environ["PATH"] = path
    show.start(1, 2, 3)
    check("three streams are live beside the recording", all(show.live(n) for n in (1, 2, 3)))
    check("the second one's encoder is the stand-in that hangs", any(MARK in a for a in mine()))
    time.sleep(5)
    before = ticks(show)
    asked = time.monotonic()
    for n in (1, 2, 3):
        show.ask("/api/stream/stop", {"target": n})
    show.ask("/api/record/stop", {})
    others = hung = None
    while hung is None and time.monotonic() - asked < 60:
        rows = {(d["kind"], d["id"]): d["state"] for d in (show.media() or {"destinations": []})["destinations"]}
        now = time.monotonic() - asked
        if others is None and rows and all(s in ("off", "stopped") for k, s in rows.items() if k != ("stream", 2)):
            others = now
            check("the hung one is still there when the others have ended", any(MARK in a for a in mine()), rows)
        if not any(MARK in a for a in mine()):
            hung = now
        time.sleep(0.05)
    after = ticks(show)
    ends = {(d["kind"], d["id"]): (d["state"], d.get("finalized"), d.get("fault")) for d in show.media()["destinations"]}
    check("only the hung one failed", len(ends) == 4 and all((state == "failed") == (k == ("stream", 2)) for k, (state, _, _) in ends.items()), ends)
    say = lambda t: "never" if t is None else "%.2f s" % t
    check("the others end within %g s" % OTHERS_S, others is not None and others <= OTHERS_S, say(others))
    check("the hung one is ended after its %d s and within %g s" % (DRAIN_S, HUNG_S), hung is not None and DRAIN_S - 0.1 <= hung <= HUNG_S, say(hung))
    check("the show is not late and skips nothing meanwhile", after == before, "late and skipped %s, then %s" % (before, after))
    end = show.end()
    # An output that failed makes the daemon end with 1, and it says why.
    why = "media shutdown reported an incomplete recording or a provider fault"
    check("the daemon ends by itself and says that an output failed", end == 1 and why in lab.text(show.log), "%s; %s" % (end, lab.text(show.log)[-300:]))
    program = show.program()
    # Repeats tell how fast this build draws, and that is not the question here. The recording starts before the clip shows.
    lost = [i for i, code in enumerate(program.seen) if not code]
    check("the recording plays and misses nothing", program.missing == program.back == 0 and lost == list(range(len(lost))) and len(lost) < 30 and program.count > 150,
          "%s; unreadable ones at %s" % (program.says(), lost[:20]))
    for _ in range(40):
        left = mine()
        if not left:
            break
        time.sleep(0.1)
    check("no process is left", not left, left)
finally:
    lab.end_all()
    subprocess.run(["pkill", "-KILL", "-f", MARK.replace(".", "[.]")])
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:2000])
sys.exit(1 if FAILED else 0)
