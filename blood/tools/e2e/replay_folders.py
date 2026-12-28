"""The cases of replay_folders.sh. usage: replay_folders.py CASE...   CASE = one | two"""
import json, os, re, shutil, sys, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_speed as rs
from url_lib import server

LAUNCHES = int(os.environ.get("FOLDERS_LAUNCHES", "3"))
OTHER, READ_US, PLAY = 121, 4000, 10  # The second deck, how much longer each read takes for both, and seconds of their play.
SHOW = os.environ.get("FOLDERS_SHOW", "")


def give_folders(d, disks):
    """A --replay-camera-dir for every stored camera."""
    for c in rs.STORED:
        os.makedirs(f"{disks}/{c}")
        d.args += ["--replay-camera-dir", f"{c}={disks}/{c}"]


def no_blame(name, d):
    """A deck whose read is refused shows its last picture, is silent, and says so in the log."""
    words = ("deck audio", "deck picture", "is not recorded for replay", "loses pictures in replay")
    bad = [line.strip()[:200] for line in open(d.log, errors="replace") if any(w in line for w in words)]
    rx.check(f"{name}: no read of a deck was refused, and no replay disk is blamed", not bad, f"{len(bad)} lines {bad[:3]}")


class Daemon(rs.Daemon):
    last_one = None

    def launch(self):
        Daemon.last_one = self
        self.disks = f"{self.dir}/disks"
        give_folders(self, self.disks)
        super().launch()


class TwoDecks(Daemon):
    def launch(self):
        path = self.bundle + "/project.json"
        whole = json.load(open(path))
        p = whole["project"]
        row = json.loads(json.dumps(next(i for i in p["inputs"] if i["id"]["value"] == 1)))
        strip = json.loads(json.dumps(next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)))
        row.update(id={"value": OTHER}, name="Replay B", kind="Replay")
        strip["input"] = {"value": OTHER}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
        json.dump(whole, open(path, "w"))
        more, disks = {}, f"{self.dir}/disks"
        if not SHOW:
            with open(self.dir + "/gate", "wb") as f:
                f.write(bytes(16))
            more = dict(LD_PRELOAD=rx.WORK + "/slow_disk.so", SLOW_ROOT=disks, SLOW_SEE=disks, SLOW_GATE=self.dir + "/gate", SLOW_LOG=self.dir + "/calls", SLOW_READ=str(READ_US))
        os.environ.update(more)
        try:
            super().launch()
        finally:
            for k in more:
                del os.environ[k]

    def show(self, deck):
        # The keys of replay_speed.py's own switch are good for one use.
        for what, body in (("preview", {"input": deck}), ("cut", {})):
            ask = rs.urllib.request.Request(f"http://127.0.0.1:{self.http}/api/switch/{what}", json.dumps(dict(body, idempotency_key=f"show-{deck}-{what}")).encode(),
                                            {"Authorization": f"Bearer {rx.OPERATOR}", "Content-Type": "application/json"})
            rs.urllib.request.urlopen(ask, timeout=10).read()


def plays_in(numbers):
    """The camera's picture numbers on Program, one list for each time they ran forward."""
    plays, begin = [], 0
    for i in range(1, len(numbers) + 1):
        if i == len(numbers) or numbers[i] < numbers[i - 1]:
            if numbers[i - 1] > numbers[begin]:
                plays.append(numbers[begin:i])
            begin = i
    return plays


def two():
    """Both decks play the same event from one camera's folder, while that camera is recorded there. Program shows the first
    deck for one half and the second, which began a little later, for the other. The log speaks for both all the time."""
    if shutil.disk_usage(rx.WORK).free < 14 << 30:
        raise SystemExit("replay_folders needs 14 GiB of free disk")
    d = TwoDecks("folders-two")
    try:
        # An input shows its first picture for a while and then catches up. That is not what is judged here.
        time.sleep(PLAY + 6)
        end = time.time() + 40
        while d.cli("replay", "capture-last", PLAY).returncode != 0:
            if time.time() > end:
                print(d.last.stderr[-300:], open(d.log).read()[-1500:])
                raise SystemExit(f"no event of {PLAY} s could be captured")
            time.sleep(0.5)
        event = max(e["id"] for e in d.status()["events"])
        for deck in (rs.DECK, OTHER):
            d.do("replay", "cue", deck, event, "--angle", rs.CAM)
        d.show(rs.DECK)
        time.sleep(0.4)
        for deck in (rs.DECK, OTHER):
            d.do("replay", "play", deck, "--speed", 100)
        time.sleep(PLAY / 2)
        d.show(OTHER)
        time.sleep(PLAY / 2 + 0.7)
        rx.check("two: the daemon ends in order", d.stop() == 0)
        m = d.session()
    finally:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)
        shutil.rmtree(d.disks, ignore_errors=True)
    no_blame("two", d)
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): f"{d.dir}/rec/{f['file']}" for f in m["files"]}
    live = [n[1] for n in rx.file_numbers(files[rs.CAM]) if n]
    plays = plays_in([n[1] for n in rx.file_numbers(files["Program"]) if n and n[0] == rs.CAM])
    if not rx.check("two: Program has both plays", len(plays) == 2, f"{[len(p) for p in plays]}"):
        return
    for name, shown in zip(("the first deck", "the second deck"), plays):
        count, odd, same = rs.judge(shown, live, 1, 1)
        rx.check(f"two: {name} shows every picture once", same and count > (PLAY / 2 - 1.5) * rx.FPS,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")


def one(turn):
    """A launch of replay_speed.py, whose cameras have folders of their own."""
    rs.Daemon = Daemon
    try:
        rs.one(f"folders{turn}")
    finally:
        shutil.rmtree(Daemon.last_one.disks, ignore_errors=True)  # As much as the store.
    no_blame(f"folders{turn}", Daemon.last_one)


def main():
    cases = sys.argv[1:]
    if not cases or set(cases) - {"one", "two"} or (SHOW and cases != ["two"]):
        raise SystemExit("usage: replay_folders.py CASE...   CASE = one | two. FOLDERS_SHOW goes with two alone")
    if SHOW:
        width, height, rate = map(int, re.fullmatch(r"(\d+)x(\d+)@(\d+)", SHOW).groups())
        rs.SIZE, rx.FPS, rx.RATE = (width, height), rate, (rate, 1)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    try:
        time.sleep(3)
        if "two" in cases:
            two()
        for turn in range(1, LAUNCHES + 1) if "one" in cases else ():
            one(turn)
    finally:
        for c in cams:
            c.stop()
        mtx.kill()
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
