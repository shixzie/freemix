"""The cases of replay_disks.sh, which mounts the image of input 102 and cleans up. The show and the reader of the
segments are those of replay_roots.py."""
import fcntl
import json
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import time

os.environ.setdefault("REPLAY_ROOTS_CHANNELS", "2")
import replay_export as rx
import replay_roots as roots

BASE, CAMERAS, FPS = roots.BASE, roots.CAMERAS, roots.FPS
MOUNT = Path(os.environ["MNT"])
HUNG, GONE, FULL = 102, 103, 104
HOMES = {c: BASE for c in CAMERAS} | {HUNG: MOUNT, FULL: Path(os.environ["MNT_FULL"])}
UNTOUCHED = [c for c in CAMERAS if c not in (HUNG, GONE, FULL)]
MIB = 1 << 20
# Enough for the whole run: what is judged at the end must not have been given up for new pictures.
roots.MIB = 1024


def say(text):
    print("PASS " + text, flush=True)


def freeze(on):
    subprocess.run(["fsfreeze", "-f" if on else "-u", str(MOUNT)], check=True, timeout=20)


class Station(roots.Station):
    def __init__(self):
        super().__init__(CAMERAS)
        moved = {f"{c}={BASE}/camera {c}": f"{c}={HOMES[c]}/camera {c}" for c in CAMERAS}
        self.args = [moved.get(a, a) for a in self.args]

    def launch(self):
        self.log = str(BASE / f"daemon{len(list(BASE.glob('daemon*.log')))}.log")
        try:
            super().launch()
        finally:
            (BASE / "daemon.pid").write_text(str(self.p.pid))

    def __exit__(self, *unused):
        # A daemon with a call into a frozen file system does not end before the thaw.
        subprocess.run(["fsfreeze", "-u", str(MOUNT)], stderr=subprocess.DEVNULL)
        self.kill()

    def lines(self):
        return [x for x in Path(self.log).read_text(errors="replace").splitlines() if x.startswith("freemixd: replay:")]

    def rows(self):
        return {r["input"]: r for r in self.status()["recorded"]}

    def until(self, what, good, seconds):
        """Asks until `good` holds for the rows of the sources. Returns them and how long it took."""
        began = time.monotonic()
        while True:
            rows = self.rows()
            if good(rows):
                return rows, time.monotonic() - began
            assert time.monotonic() - began < seconds, (what, rows, self.lines())
            time.sleep(0.1)

    def skipped(self):
        r = self.cli("stats", "--json")
        assert r.returncode == 0, r.stderr[-300:]
        return next(int(x["value"]) for x in json.loads(r.stdout)["rows"] if x["metric"] == "show.skipped")


def stopped(rows):
    return {c: r["stopped"] for c, r in rows.items() if r.get("stopped")}


def grows(daemon, cameras, seconds):
    """Every one of these gets new pictures."""
    first = daemon.rows()
    rows, _ = daemon.until(f"{cameras} go on", lambda now: all(now[c]["last_frame"] > first[c]["last_frame"] + FPS // 2 for c in cameras), seconds)
    return rows


def hang(daemon):
    others = [c for c in CAMERAS if c != HUNG]
    freeze(True)
    began = time.monotonic()
    # First what it is about, and then the word. The queue takes some two seconds of pictures, so all the others can only go
    # on for longer than that if the worker does.
    time.sleep(3)
    grows(daemon, others, 5)
    _, took = daemon.until("the frozen disk is named", lambda rows: stopped(rows) == {HUNG: "disk_hangs"}, 5)
    took += 3
    # Five whole seconds in which only the others were recorded.
    time.sleep(max(0, began + 7 - time.monotonic()))
    ask = time.monotonic()
    assert daemon.do("replay", "capture-last", 5).returncode == 0
    waited = time.monotonic() - ask
    event = daemon.status()["events"][-1]
    assert sorted(event["angles"]) == others, event
    time.sleep(max(0, began + 10 - time.monotonic()))
    assert stopped(daemon.rows()) == {HUNG: "disk_hangs"}, daemon.rows()
    freeze(False)
    thawed = time.monotonic()
    daemon.until("the thawed disk is recorded again", lambda rows: not stopped(rows), 5)
    grows(daemon, CAMERAS, 5)
    told = [x for x in daemon.lines() if f"input {HUNG} " in x]
    # First the pictures wait in the queue, and nothing is said to be lost before it is.
    assert len(told) == 3 and "waits for its replay disk" in told[0] and "Nothing is lost yet" in told[0], told
    assert "is not recorded for replay: its replay disk does not answer" in told[1] and "recorded for replay again" in told[2], told
    say(f"a disk frozen for {thawed - began:.1f} s was named within {took:.1f} s, the seven others went on, their event was saved in {waited:.1f} s, and input {HUNG} is recorded again")
    return event


def swap(daemon):
    place, away = BASE / f"camera {GONE}", BASE / "elsewhere"
    place.rename(away)
    place.write_text("not a directory")
    grows(daemon, [c for c in CAMERAS if c != GONE], 5)
    daemon.until("the missing directory is named", lambda rows: stopped(rows) == {GONE: "disk_gone"}, 5)
    place.unlink()
    away.rename(place)
    daemon.until("the directory is back", lambda rows: not stopped(rows), 5)
    grows(daemon, CAMERAS, 5)
    told = [x for x in daemon.lines() if f"input {GONE} " in x]
    assert len(told) == 2 and "gone or was exchanged" in told[0] and "recorded for replay again" in told[1], told
    say(f"a directory that a file took the place of was named, and input {GONE} is recorded again since it is back")


def fill(daemon):
    home, others = HOMES[FULL], [c for c in CAMERAS if c != FULL]
    room = os.statvfs(home)
    ballast = home / "ballast"
    with ballast.open("wb") as f:
        os.posix_fallocate(f.fileno(), 0, room.f_bavail * room.f_frsize - 400 * MIB)
    time.sleep(3)
    grows(daemon, others, 5)
    daemon.until("the full disk is named", lambda rows: stopped(rows) == {FULL: "disk_full"}, 5)
    # More than the reserve of 512 MiB, but not by the 256 MiB that keep it from starting and stopping.
    os.truncate(ballast, ballast.stat().st_size - 200 * MIB)
    time.sleep(3)
    assert stopped(daemon.rows()) == {FULL: "disk_full"}, daemon.rows()
    ballast.unlink()
    daemon.until("the disk has room again", lambda rows: not stopped(rows), 5)
    grows(daemon, CAMERAS, 5)
    told = [x for x in daemon.lines() if f"input {FULL} " in x]
    assert len(told) == 2 and "disk is full" in told[0] and "recorded for replay again" in told[1], told
    say(f"a full disk was named, the seven others went on, and input {FULL} is recorded again since there is room to spare")


def stop_frozen(daemon):
    freeze(True)
    before = len(daemon.lines())
    daemon.until("the frozen disk is named again", lambda rows: stopped(rows) == {HUNG: "disk_hangs"}, 5)
    # The log follows the status by up to a second. A second hang has to be told as the first was.
    end = time.monotonic() + 5
    told = []
    while not told and time.monotonic() < end:
        time.sleep(0.1)
        told = [x for x in daemon.lines()[before:] if f"input {HUNG} is not recorded for replay: its replay disk does not answer" in x]
    assert len(told) == 1, daemon.lines()[before:]
    daemon.p.send_signal(signal.SIGTERM)
    began, closed = time.monotonic(), None
    while True:
        text = Path(daemon.log).read_text(errors="replace")
        if closed is None and "checkpoint saved" in text:
            closed = time.monotonic() - began
        if f"--replay-camera-dir of input {HUNG} does not answer" in text:
            break
        assert time.monotonic() - began < 60, text[-1500:]
        time.sleep(0.1)
    ended = time.monotonic() - began
    assert closed is not None, "the project was not closed before the daemon gave up on the disk"
    time.sleep(0.5)
    # The kernel keeps the thread, and with it what is left of the process and its open files, until the thaw. The next daemon
    # may still have the state of the web devices, which is not on that disk.
    assert daemon.p.poll() is None, "the disk did not hang any more"
    locks = list(Path(os.environ.get("XDG_STATE_HOME") or BASE / "home").rglob("web-devices.lock"))
    assert len(locks) == 1, locks
    with locks[0].open("rb+") as f:
        fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
    freeze(False)
    code = daemon.p.wait(20)
    # The show ended in order and its project is closed. What is missing on that disk is said in the log.
    assert code == 0, (code, Path(daemon.log).read_text(errors="replace")[-1500:])
    say(f"stopped with a frozen disk: the project was closed after {closed:.1f} s, the daemon gave up after {ended:.1f} s and ended with {code} at the thaw")


def frames(camera):
    """The ticks of a camera's pictures in all of its segments."""
    ticks = []
    for path in sorted((HOMES[camera] / f"camera {camera}" / "media").glob("*.fmr")):
        with path.open("rb") as f:
            header = f.read(64)
            assert header[:8] == b"FMXRPL01", (path, header[:8])
            width, height = struct.unpack_from("<II", header, 32)
            count = 0
            while True:
                head = f.read(64)
                assert len(head) == 64, ("no end mark", path)
                if head[:8] == b"FMXEND01":
                    assert struct.unpack_from("<Q", head, 16)[0] == count and not f.read(1), ("end mark", path)
                    break
                assert head[:8] == b"FMFRAM01", (path, head[:8])
                at, _, samples = struct.unpack_from("<qII", head, 8)
                ticks.append(((at + 1) * FPS - 1) // roots.NS)
                f.seek(width * height * 4 + samples * 2 * 4, 1)
                count += 1
    assert ticks and len(set(ticks)) == len(ticks), camera
    return set(ticks)


def judge(event, first, last, skipped):
    """`first` and `last` are ticks between which every untouched camera should have every picture."""
    seen = {c: frames(c) for c in CAMERAS}
    want = set(range(first, last))
    gaps = {c: want - seen[c] for c in UNTOUCHED}
    of_all = set.intersection(*gaps.values())
    single = {c: sorted(g - of_all)[:5] for c, g in gaps.items() if g - of_all}
    assert not single, f"pictures that only some of the untouched cameras lack: {single}"
    assert len(of_all) <= skipped, f"every untouched camera lacks {len(of_all)} pictures, and the show left out {skipped} ticks: {sorted(of_all)[:10]}"
    # The queue keeps the first 60 pictures of the hang, and they are stored after the thaw.
    hung = set(range(event["out_frame"] - 2 * FPS, event["out_frame"])) & seen[HUNG]
    assert not hung, f"input {HUNG} has pictures from the time when its disk was frozen"
    if of_all:
        print(f"NO VERDICT: the machine was too busy to judge. The show itself left out {skipped} ticks, {len(of_all)} of them in the time that counts")
        raise SystemExit(75)
    say(f"each of the {len(UNTOUCHED)} untouched cameras has all {len(want)} pictures of {len(want) / FPS:.0f} s, and every segment of all eight is whole")


def main():
    roots.prepare()
    with Station() as daemon:
        daemon.until("all are recorded", lambda rows: all(rows[c]["segments"] for c in CAMERAS) and not stopped(rows), 20)
        first = max(r["last_frame"] for r in daemon.rows().values())
        before = daemon.skipped()
        time.sleep(3)
        event = hang(daemon)
        swap(daemon)
        fill(daemon)
        last = min(daemon.rows()[c]["last_frame"] for c in UNTOUCHED)
        skipped = daemon.skipped() - before
        stop_frozen(daemon)
    with Station() as back:
        saved = next((e for e in back.status()["events"] if e["id"] == event["id"]), None)
        assert saved and saved["complete"] and sorted(saved["angles"]) == sorted(event["angles"]), saved
        grows(back, CAMERAS, 10)
        assert back.stop() == 0, back.lines()
    say("the next start has the event that was saved during the hang, complete, and records all eight")
    judge(event, first, last, skipped)


if __name__ == "__main__":
    try:
        main()
    except AssertionError as e:
        print("FAIL", *e.args, flush=True)
        sys.exit(1)
