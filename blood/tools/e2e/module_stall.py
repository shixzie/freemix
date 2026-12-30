"""The file of a script's module on a disk that stands still, and on one that fails. Run by module_stall.sh. Linux only.

The show is judged by the recording of its Program: two movies whose every picture says its number, and cuts between them from just
before the disk stands still until just after. In that stretch each picture must be there once. The daemon's own count of skipped
frames starts only after eight frames of catching up, so it does not see a stop of a quarter of a second.

FM_MODULE_STALL_WRONG=1 lets nothing stand still or fail. The script must then say so and fail: it may not take a quick disk for a
show that did not wait."""
import json, mmap, os, re, signal, struct, subprocess, sys, threading, time
sys.path.insert(0, "tools/e2e")
from web_cdp import BIN, WORK
from delay_kit import FPS, coded
from program_film import film_parts
from schedule_media import H, W, read_pictures
from wasm_daemon import Show, digest, expect, judge, module, passed

SWAPS, SECOND, LAPS, OTHER, CUTTER = 1, 2, 3, 4, 5
STALL = 3.0
# More than the authority keeps at hand when no script names them: MAX_IDLE_MODULES in pkgs/control/script_wasm.blood.
VARIANTS = 8
HEALTHY, STANDS_STILL, FAILS = 0, 3, 4
MOVIES = 50, 52             # two inputs, each a movie of as many pictures as its numbers have room for
FRAMES = 4050
GAP_US = 2_000_000 // FPS     # two pictures
WRONG = os.environ.get("FM_MODULE_STALL_WRONG") == "1"


class Disk:
    """What slow_disk.c does to the files of modules, from now for so many seconds."""
    def __init__(self, name):
        self.path = os.path.join(WORK, name + ".gate")
        with open(self.path, "wb") as f: f.write(bytes(16))
        with open(self.path, "r+b") as f: self.map = mmap.mmap(f.fileno(), 16)
        self.log = os.path.join(WORK, name + ".calls")

    def is_now(self, how, seconds=0.0):
        began = time.monotonic_ns()
        self.map[0:8] = struct.pack("=Q", began + int(seconds * 1e9))
        self.map[8:16] = struct.pack("=Q", HEALTHY if WRONG else how)
        return began

    def calls(self, since, ops=("open", "read")):
        """(thread, start in ns, time in us, path, call) of the calls on the files of modules; of every kind without `ops`."""
        rows = [line.rstrip("\n").split(" ", 4) for line in open(self.log)] if os.path.exists(self.log) else []
        return [(int(t), int(at), int(us), path, op) for op, t, at, us, path in rows
                if (not ops or op in ops) and "/assets/" in path and ".mp4" not in path and int(at) >= since]


def variant(n):
    """The cutter with a section that no engine reads, so that each has its own digest."""
    path = os.path.join(WORK, "cutter-%d.wasm" % n)
    note = b"\x04note" + bytes([n])
    with open(module("cutter"), "rb") as f, open(path, "wb") as out: out.write(f.read() + bytes([0, len(note)]) + note)
    return path


def movie_show(name):
    """Makes the project of a show with the two movies on Program and Preview."""
    bundle = os.path.join(WORK, name + ".freemix")
    subprocess.run([os.path.join(BIN, "freemix-cli"), "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    for number in MOVIES:
        coded(number, FRAMES, "%s/assets/movie%d.mp4" % (bundle, number))
        row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
        row.update(id={"value": number}, name="Movie %d" % number, kind={"Media": {"asset_uri": "asset://movie%d.mp4" % number}})
        strip["input"] = {"value": number}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    p["main_mix"] = {"desired_program": {"value": MOVIES[0]}, "desired_preview": {"value": MOVIES[1]}}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)


def begin(name, record=None):
    """A show whose files of modules go through the shim. Its folder has to be there first: the shim wants its real path."""
    if record: movie_show(name)
    show = Show(name)
    show.stop()
    if record: show.media = ["--native-media", "--record-program", record, "--record-on-start"]
    disk = Disk(name)
    root = os.path.realpath(show.bundle)
    show.more_env = dict(LD_PRELOAD=os.environ["FM_SHIM"], SLOW_ROOT=root, SLOW_SEE=root, SLOW_GATE=disk.path, SLOW_LOG=disk.log, SLOW_FILES="/assets/", SLOW_FILES_NOT=".mp4")
    show.start()
    return show, disk


def judge_recording(path, cuts, bad):
    """The pictures from the first cut to the last: which movie, which of its pictures. `cuts` are all that the show was sent."""
    seen = [row for one in film_parts(path) for row in read_pictures(one)]
    at = [i for i in range(1, len(seen)) if seen[i] and seen[i - 1] and seen[i][0] != seen[i - 1][0]]
    if len(at) != cuts:
        bad.append("%d cuts were sent and the recording of %d pictures has %d" % (cuts, len(seen), len(at)))
    if len(at) < 2: return
    part = seen[at[0]:at[-1] + 1]
    longest = stands = 1
    twice = missing = 0
    for a, b in zip(part, part[1:]):
        stands = stands + 1 if a == b else 1
        longest = max(longest, stands)
        if a and b and a[0] == b[0]:
            twice += a[1] == b[1]
            missing += abs(b[1] - a[1] - 1) if a[1] != b[1] else 0
    lost = part.count(None)
    print("   recording: %d pictures between the first cut and the last of %d, the longest stood for %d, %d shown twice, %d missing, %d not readable" %
          (len(part), len(at), longest, twice, missing, lost), flush=True)
    if len(part) < STALL * FPS: bad.append("the stretch with the cuts has only %d pictures" % len(part))
    if longest > 1 or twice or missing or lost:
        bad.append("in the recording a picture stood for %d pictures (%d ms); %d shown twice, %d missing, %d not readable" %
                   (longest, longest * 1000 // FPS, twice, missing, lost))


def stands_still():
    take = os.path.join(WORK, "program.mp4")
    show, disk = begin("still", take)
    # The show runs on the daemon's first thread. The opening may read; that is over.
    opened = time.monotonic_ns()
    texts = []
    for n in range(VARIANTS):
        show.script("script", "edit" if n else "create", *(["--wasm", variant(n), str(SWAPS)] + (["name:Swaps"] if n else ["Swaps"])), "--as-admin")
        texts.append(show.asked("script", "show", str(SWAPS))["detail"]["source"])
    expect(len(set(texts)) == VARIANTS, "the variants are not different modules")
    # Back to the last one that is at hand by itself. The one before it has been let go.
    named = lambda: show.row(SWAPS)["module"]["sha256"]
    names = [re.search("sha256=([0-9a-f]{64})", t).group(1) for t in texts]
    expect(named() == names[-1], "the script does not run the last variant: %s" % show.row(SWAPS))
    back = VARIANTS - 1
    while True:
        base = time.monotonic_ns()
        show.script_once("undo")
        back -= 1
        show.until("undo %d is there" % back, lambda: named() == names[back])
        show.until("undo %d can run" % back, lambda: not show.row(SWAPS).get("issue"))
        time.sleep(0.2)
        if any(names[back] in row[3] for row in disk.calls(base)): break
        expect(back > 2, "no undo had to read a module: they are all kept at hand")
    # The next two are not at hand either.
    for number in MOVIES:
        code, told = show.api("POST", "/api/media/control", {"input": number, "operation": "play", "idempotency_key": "play-%d" % number})
        expect(code == 200, "movie %d does not play: %s %s" % (number, code, told))
    time.sleep(2)
    # The gap covers the last minute, and the show may have had one while it opened.
    show.until("a minute without a long gap", lambda: show.stats()["show.gap_max"] <= GAP_US, 80)
    before = show.stats()
    show.switch("cut")

    # What is wrong is told together at the end: a show that waits spoils every one of these.
    bad = []
    check = lambda good, text: good or bad.append(text)
    began = disk.is_now(STANDS_STILL, STALL)
    left = lambda: STALL - (time.monotonic_ns() - began) / 1e9
    show.script_once("undo")
    row = show.row(SWAPS)
    check(row["module"]["sha256"] == names[back - 1] and row.get("issue") == "script_module_unread", "the undo while the disk stood still: %s" % row)
    told = {}

    def ask(name, *words):
        try: told[name] = show.agent(*words)
        except Exception as why: told[name] = why

    slowest, cuts, looks = 0.0, 1, 0      # one cut was before the disk stopped
    download = threading.Thread(target=ask, args=("download", "scripts.wat", {"script": str(SWAPS)}))
    download.start()
    while left() > STALL * 0.6:
        at = time.monotonic()
        show.switch("cut")
        slowest, cuts = max(slowest, time.monotonic() - at), cuts + 1
        time.sleep(0.1)
    # The save names the revision that it changes, so nothing else changes the show from here on.
    save = threading.Thread(target=ask, args=("save", "scripts.module", {"script": str(SECOND), "name": "Second", "manifest": texts[back - 2]}, "edit"))
    save.start()
    while left() > STALL * 0.15:
        at = time.monotonic()
        show.status()
        slowest, looks = max(slowest, time.monotonic() - at), looks + 1
        time.sleep(0.1)
    out = download.is_alive() and save.is_alive()
    download.join(20); save.join(20)
    show.until("the script can run", lambda: not show.row(SWAPS).get("issue"))
    show.switch("cut")
    cuts += 1
    # The figures are made once a second.
    time.sleep(1.5)
    after = show.stats()
    skipped, gap = after["show.skipped"] - before["show.skipped"], after["show.gap_max"]
    waited = [row for row in disk.calls(began) if row[1] < began + int(STALL * 1e9) and row[2] > STALL * 100_000]
    print("   %d cuts and %d looks while the disk stood still, the slowest answered after %.0f ms; %d reads of modules waited, in %d threads; the show skipped %d frames, the longest gap was %.1f ms" %
          (cuts, looks, slowest * 1000, len(waited), len({r[0] for r in waited}), skipped, gap / 1000), flush=True)
    check(waited, "nothing had to wait for the file of a module: this run shows nothing")
    check(not skipped, "the show skipped %d frames" % skipped)
    check(gap <= GAP_US, "%.1f ms between two pictures" % (gap / 1000))
    own = [row for row in disk.calls(opened, None) if row[0] == show.child.pid]
    check(not own, "the show's own thread touched files of modules %d times (%s), for up to %d ms" %
          (len(own), ", ".join(sorted({r[4] for r in own})), max([r[2] for r in own] or [0]) // 1000))
    check(cuts >= 5 and looks >= 5 and slowest < STALL / 4, "%d cuts, %d looks, the slowest in %.2f s" % (cuts, looks, slowest))
    check(out, "the download or the save was answered while the disk stood still")
    check(all(isinstance(told.get(name), dict) for name in ("download", "save")), "answers: %s" % {k: str(v)[:300] for k, v in told.items()})
    if not bad:
        check(told["download"]["sha256"] == names[back - 1], "another module was sent: %s" % str(told["download"])[:200])
        row = show.row(SECOND)
        check(row["module"]["sha256"] == names[back - 2] and not row.get("issue"), "the script saved meanwhile: %s" % row)
    # Its cuts would come into the recording, so it runs after the stretch that is judged, and only once that is whole.
    show.stop()
    judge_recording(take, cuts, bad)
    expect(not bad, "; ".join(bad))
    show.media = ["--sim"]
    show.start()
    show.script("script", "run", str(SECOND))
    show.until("it runs", lambda: show.run_state(SECOND) == "waiting")
    show.stop()
    passed("while the files of modules stand still for %g s the show cuts and its recording has every picture once; the undo, the download and the save get theirs afterwards" % STALL)


def fails():
    show, disk = begin("fails")
    show.script("script", "create", "--wasm", module("laps"), str(LAPS), "Laps", "--as-admin")
    show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", "--as-admin")
    show.script("script", "run", str(LAPS))
    said = lambda: [text for kind, text in show.log_of(LAPS) if kind == "said"]
    show.until("two laps", lambda: len(said()) == 2)
    time.sleep(1.2)
    show.child.send_signal(signal.SIGKILL)
    show.child.wait(10)

    for turn in (1, 2):
        # From before the daemon starts until it stops.
        since = disk.is_now(FAILS, 600)
        show.start()
        row = show.row(LAPS)
        expect(row.get("issue") == "script_module_unread" and not row.get("held"), "start %d with a disk that fails: %s" % (turn, row))
        expect(disk.calls(since), "nothing tried to read a module at start %d" % turn)
        # The project's rows are written anew.
        show.script("script", "edit" if turn > 1 else "create", str(OTHER), *(["text:cut 1"] if turn > 1 else ["Other", "text:cut 2"]), "--as-admin")
        # Another one, for whoever runs a script again gives up what was kept of it.
        show.script("script", "run", str(CUTTER))
        show.until("it fails", lambda: show.run_state(CUTTER) == "faulted")
        words = [text for kind, text in show.ended_log(CUTTER) if kind == "failed"]
        expect(words and "the project folder does not give the file of its module" in words[-1], "why it failed: %s" % show.log_of(CUTTER)[-3:])
        expect(len(said()) == 2, "it said more than two laps: %s" % said())
        show.stop()
    expect(os.path.exists(os.path.join(show.bundle, "assets", digest("laps")[:2], digest("laps"))), "the module of the kept run was cleared away")

    disk.is_now(HEALTHY)
    show.start()
    row = show.row(LAPS)
    expect(row.get("held") and not row.get("issue"), "with a healthy disk the run is not held: %s" % row)
    show.script("script", "resume", str(LAPS), "ticket:" + show.asked("script", "show", str(LAPS))["detail"]["ticket"])
    show.until("the third lap", lambda: "lap 3" in said())
    expect(said()[:3] == ["lap 1", "lap 2", "lap 3"], "laps: %s" % said())
    show.stop()
    passed("a held run whose module two starts could not read comes back at the third, and goes on with lap 3")


def main():
    stands_still()
    fails()


if __name__ == "__main__": judge(main)
