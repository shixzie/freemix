"""The cases of replay_folders.sh. usage: replay_folders.py CASE...   CASE = one | two"""
import glob, json, os, re, shutil, struct, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_speed as rs
from url_lib import server

LAUNCHES = int(os.environ.get("FOLDERS_LAUNCHES", "3"))
OTHER, PLAY = 121, 10  # The second deck, and seconds of their play.
SHOW = os.environ.get("FOLDERS_SHOW", "")
READ_US = int(os.environ.get("FOLDERS_READ_US", "0" if SHOW else "4000"))  # So much longer each read takes for both.
LIMIT_MS = 440  # More than the 400 ms that the worker may wait for one folder in a second while it is behind.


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
        if READ_US:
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


def were_slow(d, begun):
    """How long the reads below the decks' folder took in each second of the play, by the shim's log."""
    ms = [0.0] * (PLAY - 2)
    for line in open(d.dir + "/calls", errors="replace"):
        word = line.rstrip("\n").split(" ", 4)
        if len(word) == 5 and word[0] == "read" and word[4].startswith(f"/{rs.CAM}/"):
            second = int(word[2]) / 1e9 - begun
            if 0 <= second < len(ms):
                ms[int(second)] += int(word[3]) / 1e3
    rx.check(f"two: the reads of the decks took more than {LIMIT_MS} ms in each second", min(ms) > LIMIT_MS, [round(x) for x in ms])


def stored(folder):
    """(time in ns, number) of every picture in a camera's files, from the heads alone."""
    out = []
    for path in glob.glob(f"{folder}/media/*.fmr"):
        size = os.path.getsize(path)
        with open(path, "rb") as f:
            head = f.read(64)
            assert head[:8] == b"FMXRPL01", head[:8]
            width, height = struct.unpack_from("<II", head, 32)
            while f.tell() + 64 <= size:
                row = f.read(64)
                if row[:8] != b"FMFRAM01":
                    break
                at, _, count, number = struct.unpack_from("<qIIQ", row, 8)
                f.seek(width * height * 4 + count * 2 * 4, 1)
                out.append((at, number))
    return sorted(out)


def none_lost(d):
    """The numbers are those of the show's pictures, so each one that is missing was not recorded."""
    for c in rs.STORED:
        rows = stored(f"{d.disks}/{c}")
        rows = [r for r in rows if r[0] > rows[-1][0] - PLAY * 10**9]
        lost = sum(b[1] - a[1] - 1 for a, b in zip(rows, rows[1:]))
        rx.check(f"two: camera {c} was recorded meanwhile without losing a picture", lost == 0 and len(rows) >= (PLAY - 1) * rx.FPS, f"{len(rows)} pictures, {lost} missing")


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
        begun = time.monotonic()
        time.sleep(PLAY / 2)
        d.show(OTHER)
        time.sleep(PLAY / 2 + 0.7)
        rx.check("two: the daemon ends in order", d.stop() == 0)
        m = d.session()
        none_lost(d)
    finally:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)
        shutil.rmtree(d.disks, ignore_errors=True)
    no_blame("two", d)
    if READ_US:
        were_slow(d, begun)
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): whole_film(f"{d.dir}/rec/{f['file']}") for f in m["files"]}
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
