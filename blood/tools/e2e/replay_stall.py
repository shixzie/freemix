"""The cases of replay_stall.sh. usage: replay_stall.py CASE...   CASE = healthy | sync | all | all-idle, and healthy+folders | sync+folders

`sync` holds every sync below the replay's own folders for 2 s in every 5 s, `all` also writes, renames and creating
files. The disk of the show's recordings is not held. What a preload cannot model is said in slow_disk.py.
A disk that takes no writes for 2 s holds the cameras' own pictures too, and with them the deck, whether anything is
exported or not. That is a KNOWN LIMIT: `all-idle` is the same play without exports, and the pictures of both are printed,
not judged. All that is said of the exports is judged in every case.
`+folders` gives each camera a --replay-camera-dir on the same slow disk. Then the log must not name a refused read or a disk.
"""
import mmap, os, shutil, struct, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_folders
import replay_speed as rs
from url_lib import server

STALL, EVERY, PLAY = 2.0, 5.0, 20
CANCEL_WITHIN = 1.0  # From the command to an export that is told as cancelled, whatever the disk does.


class Daemon(rs.Daemon):
    @property
    def slow(self):
        return f"{self.dir}/slow"

    def __init__(self, name, folders):
        self.folders, self.holds = folders, []
        super().__init__(name)

    def launch(self):
        if self.folders:
            replay_folders.give_folders(self, f"{self.slow}/disks")
        for d in ("store", "out"):
            os.makedirs(f"{self.slow}/{d}", exist_ok=True)
        self.args = [a.replace(f"{self.dir}/store", f"{self.slow}/store").replace(f"{self.dir}/out", f"{self.slow}/out") for a in self.args]
        with open(self.dir + "/gate", "wb") as f:
            f.write(bytes(16))
        with open(self.dir + "/gate", "r+b") as f:
            self.gate = mmap.mmap(f.fileno(), 16)
        more = dict(LD_PRELOAD=rx.WORK + "/slow_disk.so", SLOW_ROOT=self.slow, SLOW_SEE=self.slow, SLOW_GATE=self.dir + "/gate", SLOW_LOG=self.dir + "/calls",
                    SLOW_SPARE=self.slow + "/store/now")  # The show's own thread writes these; they are a case of the recorder's.
        if rs.READ_US:
            more["SLOW_READ"] = str(rs.READ_US)
        os.environ.update(more)
        try:
            super().launch()
        finally:
            for k in more:
                del os.environ[k]

    def hold(self, level, over):
        while not over.is_set():
            until = time.monotonic() + STALL
            self.gate[8:16] = struct.pack("=Q", level)
            self.gate[0:8] = struct.pack("=Q", int(until * 1e9))
            self.holds.append((time.monotonic(), until))
            over.wait(EVERY)
        if self.holds:  # The last one may end here.
            self.holds[-1] = (self.holds[-1][0], min(self.holds[-1][1], time.monotonic()))
        self.gate[8:16] = bytes(8)

    def was_held(self, name, kind):
        """Every call that began in a hold must have lasted to its end, or this was a run on a quick disk."""
        ops = ("sync",) if kind == "sync" else ("sync", "write", "rename", "unlink", "link", "create")
        ends = [(op, end, until) for op, _, start, end, path in rs.shim_calls(self) if op in ops and not path.startswith("/store/now")
                for since, until in self.holds if since <= start < until]
        early = [(op, round(until - end, 3)) for op, end, until in ends if end < until - 0.002]
        meant = sum(op == ("sync" if kind == "sync" else "write") for op, _, _ in ends)
        rx.check(f"{name}: the shim held the disk's {'flushes' if kind == 'sync' else 'writes'}", meant and not early,
                 f"{meant} of them and {len(ends) - meant} other calls began in {len(self.holds)} holds, {len(early)} ended before the hold {early[:3]}")


class Export:
    def __init__(self, d, reel, job, name):
        self.d, self.job, self.name, self.told = d, job, name, []
        begun = time.monotonic()
        self.ok = d.do("reel", "export", reel, f"/exports/{name}.mp4", "--job", job).returncode == 0
        self.answered = time.monotonic() - begun

    def look(self):
        for e in self.d.status("reel").get("exports", []):
            if e["job"] == self.job:
                now = (time.monotonic(), e["state"], e["completed_frames"])
                self.told.append(now)
                return now
        return None

    def until(self, good, seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            now = self.look()
            if now and good(now):
                return now
            time.sleep(0.02)
        return None


def one(case):
    kind, _, folders = case.partition("+")
    name = rs.named(case)
    d, over = Daemon("stall-" + case, bool(folders)), threading.Event()
    idle = case == "all-idle"
    disk = threading.Thread(target=d.hold, args=(2 if case.startswith("all") else 1, over))
    try:
        time.sleep(PLAY + 8)
        d.do("replay", "capture-last", 5)
        short = max(e["id"] for e in d.status()["events"])
        d.do("replay", "capture-last", PLAY)
        event = max(e["id"] for e in d.status()["events"])
        d.do("reel", "create", "Best", f"{short}:{rs.CAM}")
        reel = max(r["reel"] for r in d.status("reel")["reels"])
        d.do("replay", "cue", rs.DECK, event, "--angle", rs.CAM)
        d.switch("preview", input=rs.DECK)
        d.switch("cut")
        time.sleep(0.5)
        if kind != "healthy":
            disk.start()
        begun = time.monotonic()
        d.do("replay", "play", rs.DECK, "--speed", 100)
        if idle:
            time.sleep(PLAY + 0.7)
            over.set()
            disk.join()
            d.stop()
            d.was_held(name, "all")
            rs.were_longer(name, d, rs.READ_US, [(begun, begun + PLAY)])
            return pictures(case, d)
        time.sleep(0.5)
        done = lambda x: x[1] in ("completed", "failed", "cancelled", "Completed", "Failed", "Cancelled")
        first = Export(d, reel, 1, "first")
        ended = first.until(done, 14)
        second = Export(d, reel, 2, "second")
        second.until(lambda x: x[2] > 5 or done(x), 5)
        asked = time.monotonic()
        d.do("reel", "cancel", 2)
        answered = time.monotonic() - asked
        gone = second.until(done, 10)
        cancelled = gone[0] - asked if gone else 99
        third = Export(d, reel, 3, "third")
        left = begun + PLAY + 0.7 - time.monotonic()
        time.sleep(max(0, left))
        over.set()
        last = third.until(done, 30)
        d.stop()
    finally:
        over.set()
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
    print(f"  {name}: starts answered after {first.answered * 1000:.0f}, {second.answered * 1000:.0f}, {third.answered * 1000:.0f} ms, cancel after {answered * 1000:.0f} ms, "
          f"told as cancelled after {cancelled * 1000:.0f} ms, first ended {ended and ended[0] - begun} s after the play began as {ended and ended[1]}")
    rx.check(f"{name}: two exports complete and one is cancelled", str(ended and ended[1]).lower() == "completed" and str(gone and gone[1]).lower() == "cancelled" and str(last and last[1]).lower() == "completed", (ended, gone, last))
    rx.check(f"{name}: a cancelled export is told so within {CANCEL_WITHIN} s", cancelled <= CANCEL_WITHIN, f"{cancelled:.3f} s")
    if kind != "healthy":
        disk.join()
        d.was_held(name, kind)
    rs.were_longer(name, d, rs.READ_US, [(begun, begun + PLAY)])
    calls = list(rs.shim_calls(d))
    for e in (first, third):
        synced = [end for op, _, _, end, path in calls if op == "sync" and f"/out/{e.name}.mp4" in path and ".json" not in path and ".edl" not in path]
        told = [t for t, state, _ in e.told if state.lower() == "completed"]
        rx.check(f"{name}: {e.name} is not told as finished before its file is on the disk", synced and told and min(told) >= max(synced), f"synced {synced and max(synced) - begun:.2f}, told {told and min(told) - begun:.2f}")
    left = [f for f in os.listdir(d.slow + "/out") if "second" in f or "partial" in f]
    rx.check(f"{name}: a cancelled export leaves nothing behind", not left, left)
    waits = {}
    for op, thread, a, b, path in calls:
        if a >= begun and b - a > 0.05:
            waits.setdefault(thread, []).append((round((b - a) * 1000), op, path[-44:]))
    print(f"  {name}: first export {first.told[0][0] - begun:.2f} to {ended[0] - begun:.2f}, cancel {asked - begun:.2f} s of the play")
    for thread, w in sorted(waits.items(), key=lambda x: -len(x[1]))[:4]:
        print(f"  {name}: thread {thread} waited {len(w)} times over 50 ms, longest {sorted(w, reverse=True)[:3]}")
    if folders:
        replay_folders.no_blame(name, d)
    pictures(case, d)


def pictures(case, d):
    name = rs.named(case)
    m = d.session()
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): f"{d.dir}/rec/{f['file']}" for f in m["files"]}
    live = [n[1] for n in rx.file_numbers(files[rs.CAM]) if n]
    every = rx.file_numbers(files["Program"])
    program = [n[1] for n in every if n and n[0] == rs.CAM]
    shutil.rmtree(d.slow, ignore_errors=True)
    start = next((i for i in range(1, len(program)) if program[i] < program[i - 1] - 2 * rx.FPS), 0)
    shown = program[start:]
    count, odd, same = rs.judge(shown, live, 1, 1)
    got = rs.trim(shown, 1, 1)
    run = longest = held = skipped = 0
    where = []
    for i, (a, b) in enumerate(zip(got, got[1:])):
        if b - a != 1 and (not where or i / rx.FPS - where[-1] > 0.3):
            where.append(round(i / rx.FPS, 1))
        run = run + 1 if a == b else 0
        held, longest = held + (a == b), max(longest, run)
        skipped += max(0, b - a - 1)
    text = f"{count} compared; {held} ticks held, {skipped} pictures skipped, longest hold {longest / rx.FPS * 1000:.0f} ms, at {where[:12]} s of the play"
    if case.startswith("all"):
        print(f"  {name}: KNOWN LIMIT, not judged: {text}")
    else:
        rx.check(f"{name}: the deck shows every picture once while exports start, cancel and finish", same and count > (PLAY - 3) * rx.FPS, text)


def main():
    rs.take(os.environ.get("STALL_SHOW", ""), int(os.environ.get("STALL_READ_US", "0")))
    judges = "exports, a cancel and the deck's pictures "
    holds = f"while the disk holds its {{}} for {STALL:g} s in every {EVERY:g} s"
    what = {"healthy": judges + "on a disk that is not held", "sync": judges + holds.format("flushes"), "all": "exports and a cancel, and not the pictures, " + holds.format("writes"),
            "all-idle": "nothing and prints the pictures " + holds.format("writes")}
    rows = [(rs.named(case), what[case.partition("+")[0]]) for case in sys.argv[1:]]
    rs.note(rows)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    try:
        time.sleep(3)
        for case in sys.argv[1:]:
            one(case)
    finally:
        for c in cams:
            c.stop()
        mtx.kill()
    rs.note(rows)
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


main()
