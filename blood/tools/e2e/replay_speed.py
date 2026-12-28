"""The cases of replay_speed.sh. usage: replay_speed.py CASE...   CASE = plain | folders | two"""
import collections, glob, json, os, re, shutil, socket, sys, threading, time, urllib.request

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

LAUNCHES = int(os.environ.get("SPEED_LAUNCHES", "12"))
STORED = (101, 102)  # The worker that plays has these to store at the same time, as in a show.
SIZE = (1280, 720)
DECK, CAM = 120, 101
FOLDER_LAUNCHES = int(os.environ.get("SPEED_FOLDER_LAUNCHES", "3"))
OTHER, READ_US, TWO_PLAY = 121, 4000, 10  # The second deck, how much longer each read takes for both, and seconds of their play.
TWO = os.environ.get("SPEED_TWO", "")
MARK, MARK_WITHIN = b'FMXEND01', 2  # First bytes of a segment's end mark (pkgs/replay_io/format.blood), and the bound in seconds.
SPEEDS = ((100, 1, 1), (50, 2, 1), (200, 1, 2))  # percent, times each picture is shown, step between pictures


class Daemon(rx.Daemon):
    def __init__(self, name, folders=False, two=False):
        self.folders, self.two = folders, two
        super().__init__(name)

    def own_disks(self):
        """Where the cameras' own folders are."""
        return f"{self.dir}/disks"

    def launch(self):
        if "--record-program" not in self.args:
            path = self.bundle + "/project.json"
            whole = json.load(open(path))
            p = whole["project"]
            row = json.loads(json.dumps(next(i for i in p["inputs"] if i["id"]["value"] == 1)))
            strip = json.loads(json.dumps(next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)))
            for deck in (DECK, OTHER) if self.two else (DECK,):
                row.update(id={"value": deck}, name=f"Replay {deck}", kind="Replay")
                strip["input"] = {"value": deck}
                p["inputs"].append(json.loads(json.dumps(row)))
                p["input_audio_strips"].append(json.loads(json.dumps(strip)))
            p["settings"]["video"].update(dims={"width": SIZE[0], "height": SIZE[1]})
            p["replay"].update(sources=[{"value": c} for c in STORED], retention_seconds=20)
            json.dump(whole, open(path, "w"))
            self.tcp, = rx.ports(1)
            self.args += ["--vmix-listen", f"127.0.0.1:{self.tcp}", "--vmix-tcp-role", "operator", "--allow-replay", "102", "--replay-max-mib", "10240", "--record-program", f"{self.dir}/rec/program.mp4", "--record-on-start"]
            for c in STORED if self.folders else ():
                os.makedirs(f"{self.own_disks()}/{c}")
                self.args += ["--replay-camera-dir", f"{c}={self.own_disks()}/{c}"]
        more = {}
        if self.two and not TWO:
            with open(self.dir + "/gate", "wb") as f:
                f.write(bytes(16))
            more = dict(LD_PRELOAD=rx.WORK + "/slow_disk.so", SLOW_ROOT=self.own_disks(), SLOW_SEE=self.own_disks(), SLOW_GATE=self.dir + "/gate",
                        SLOW_LOG=self.dir + "/calls", SLOW_READ=str(READ_US))
        os.environ.update(more)
        try:
            super().launch()
        finally:
            for k in more:
                del os.environ[k]

    def switch(self, what, key="speed", **body):
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/switch/{what}", json.dumps(dict(body, idempotency_key=f"{key}-{what}")).encode(),
                                     {"Authorization": f"Bearer {rx.OPERATOR}", "Content-Type": "application/json"})
        urllib.request.urlopen(ask, timeout=10).read()


    def fast(self, times):
        """Faster than 100 % is a shuttle, which this line asks for as a control surface does."""
        with socket.create_connection(("127.0.0.1", self.tcp), 10) as line:
            line.sendall(f"FUNCTION ReplayFastForward Channel=A&Value={times}\r\n".encode())
            end, got = time.time() + 10, b""
            while b"FUNCTION" not in got and time.time() < end:
                got += line.recv(4096)
        rx.check(f"the deck runs {times} times as fast", b"FUNCTION OK" in got, got) if b"FUNCTION OK" not in got else None


class Marks:
    """How long after a stored segment ended its end mark is in the file. The mark is written once the frames are on the disk."""
    def __init__(self, directory):
        self.directory, self.over, self.ended, self.lags, self.open = directory, False, {}, {}, []
        self.thread = threading.Thread(target=self.run)
        self.thread.start()

    def look(self):
        cameras, now = collections.defaultdict(list), time.time()
        for f in glob.glob(f"{self.directory}/**/media/c*-s*.fmr", recursive=True):
            camera, segment = os.path.basename(f)[1:-4].split("-s")
            cameras[camera].append((int(segment), f))
        for files in cameras.values():
            for _, f in sorted(files)[:-1]:  # The next one has begun.
                self.ended.setdefault(f, now)
                if f in self.lags:
                    continue
                try:
                    with open(f, "rb") as s:
                        s.seek(-64, 2)
                        if s.read(8) == MARK:
                            self.lags[f] = now - self.ended[f]
                except OSError:
                    self.ended.pop(f, None)  # Its time was over.
        self.open = [f for f in self.ended if f not in self.lags and now - self.ended[f] > MARK_WITHIN]

    def run(self):
        while not self.over:
            self.look()
            time.sleep(0.02)

    def stop(self):
        self.over = True
        self.thread.join()


def trim(shown, first, last):
    """Before and after playing a deck holds its first and last picture for any time."""
    a, b = 0, len(shown)
    while a + first < b and shown[a + first] == shown[0]:
        a += 1
    while b - last > a and shown[b - last - 1] == shown[-1]:
        b -= 1
    return shown[a:b]


def judge(shown, live, times, step):
    """Places at which a play differs from what the camera's file says, as (picture, times shown)."""
    # The event may begin in the middle of a picture that the camera repeated.
    begin = max(i for i, n in enumerate(live) if n == shown[0])
    want = [n for n in live[begin::step] for _ in range(times)]
    # What the deck stops on may lie between two steps.
    got = trim(shown, times, 1)
    while got and got[-1] == shown[-1]:
        got.pop()
    want = [n for n in want if n <= (got[-1] if got else 0)]
    had, due = collections.Counter(got), collections.Counter(want)
    return len(got), [(n, had[n], due[n]) for n in sorted(set(had) | set(due)) if had[n] != due[n]], got == want


def no_blame(name, d):
    """A deck whose read is refused shows its last picture, is silent, and says so in the log."""
    words = ("deck audio", "deck picture", "is not recorded for replay", "loses pictures in replay")
    bad = [line.strip()[:200] for line in open(d.log, errors="replace") if any(w in line for w in words)]
    rx.check(f"{name}: no read of a deck was refused, and no replay disk is blamed", not bad, f"{len(bad)} lines {bad[:3]}")


def recorded(d):
    m = d.session()
    return {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): f"{d.dir}/rec/{f['file']}" for f in m["files"]}


def plays_in(path):
    """The camera's picture numbers in a recording, one list for each time they ran forward."""
    shown = [n[1] for n in rx.file_numbers(path) if n and n[0] == CAM]
    plays, begin = [], 0
    for i in range(1, len(shown) + 1):
        if i == len(shown) or shown[i] < shown[i - 1]:
            if shown[i - 1] > shown[begin]:
                plays.append(shown[begin:i])
            begin = i
    return plays


def room():
    if shutil.disk_usage(rx.WORK).free < 14 << 30:
        raise SystemExit("replay_speed needs 14 GiB of free disk")


def first_event(d, seconds):
    """The event that is played. An input shows its first picture for a while and then catches up, which is not judged here."""
    time.sleep(4)
    end = time.time() + 40
    while d.cli("replay", "capture-last", 5).returncode != 0:
        if time.time() > end:
            print(d.last.stderr[-300:], open(d.log).read()[-1500:])
            raise SystemExit("no event could be captured")
        time.sleep(0.5)
    time.sleep(seconds + 1)
    d.do("replay", "capture-last", seconds)
    return max(e["id"] for e in d.status()["events"])


def two():
    """Both decks play the same event from one camera's folder, while that camera is recorded there. Program shows the first
    deck for one half and the second, which began a little later, for the other. The log speaks for both all the time."""
    room()
    d = Daemon("speed-two", folders=True, two=True)
    try:
        event = first_event(d, TWO_PLAY)
        for deck in (DECK, OTHER):
            d.do("replay", "cue", deck, event, "--angle", CAM)
        d.switch("preview", input=DECK)
        d.switch("cut")
        time.sleep(0.4)
        for deck in (DECK, OTHER):
            d.do("replay", "play", deck, "--speed", 100)
        time.sleep(TWO_PLAY / 2)
        d.switch("preview", key="other", input=OTHER)
        d.switch("cut", key="other")
        time.sleep(TWO_PLAY / 2 + 0.7)
        rx.check("two: the daemon ends in order", d.stop() == 0)
        files = recorded(d)
    finally:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)
        shutil.rmtree(d.own_disks(), ignore_errors=True)
    no_blame("two", d)
    live = [n[1] for n in rx.file_numbers(files[CAM]) if n]
    plays = plays_in(files["Program"])
    if not rx.check("two: Program has both plays", len(plays) == 2, f"{[len(p) for p in plays]}"):
        return
    for name, shown in zip(("the first deck", "the second deck"), plays):
        count, odd, same = judge(shown, live, 1, 1)
        rx.check(f"two: {name} shows every picture once", same and count > (TWO_PLAY / 2 - 1.5) * rx.FPS,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")


def one(turn, folders):
    room()
    d, marks = Daemon(f"speed{turn}", folders), None
    try:
        event = first_event(d, 5)
        known = {e["id"] for e in d.status()["events"]}
        d.do("replay", "cue", DECK, event, "--angle", CAM)
        d.switch("preview", input=DECK)
        d.switch("cut")
        marks, saves = Marks(d.dir), []
        for percent, times, step in SPEEDS:
            d.do("replay", "cue", DECK, event, "--angle", CAM)
            time.sleep(0.4)
            d.do("replay", "play", DECK, "--speed", percent) if percent <= 100 else d.fast(percent // 100)
            # Somebody saves another event while this one is on the air.
            begun = time.time()
            time.sleep(1)
            saved = time.time()
            d.do("replay", "capture-last", 5)
            now = {e["id"] for e in d.status()["events"]}
            rx.check(f"{turn}: an event saved during the play at {percent} % is there when the answer comes", len(now - known) == 1, f"{len(known)} before, {len(now)} after")
            known = now
            saves.append(time.time() - saved)
            time.sleep(max(0, begun + 5 * 100 / percent + 0.7 - time.time()))
        marks.stop()
        rx.check(f"{turn}: every stored segment has its end mark within {MARK_WITHIN} s, also during a play", len(marks.lags) >= 26 and not marks.open and max(marks.lags.values()) <= MARK_WITHIN,
                 f"{len(marks.lags)} segments, longest {max(marks.lags.values(), default=0):.3f} s; an event saved and listed meanwhile took {max(saves) * 1000:.0f} ms at most, with two starts of the CLI")
        rx.check(f"{turn}: the daemon ends in order", d.stop() == 0)
        files = recorded(d)
    finally:
        if marks:
            marks.over = True
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)  # 7 GB of pictures.
        shutil.rmtree(d.own_disks(), ignore_errors=True)
    if folders:
        no_blame(turn, d)
    live = [n[1] for n in rx.file_numbers(files[CAM]) if n]
    plays = plays_in(files["Program"])
    if not rx.check(f"{turn}: Program has all three plays", len(plays) == len(SPEEDS), f"{[len(p) for p in plays]}"):
        return
    for shown, (percent, times, step) in zip(plays, SPEEDS):
        count, odd, same = judge(shown, live, times, step)
        rx.check(f"{turn}: at {percent} % every picture is shown as often as it should", same and count > 60 * times // step,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")


def main():
    global SIZE
    cases = sys.argv[1:]
    if not cases or set(cases) - {"plain", "folders", "two"} or (TWO and cases != ["two"]):
        raise SystemExit("usage: replay_speed.py CASE...   CASE = plain | folders | two. SPEED_TWO goes with two alone")
    if TWO:
        width, height, rate = map(int, re.fullmatch(r"(\d+)x(\d+)@(\d+)", TWO).groups())
        SIZE, rx.FPS, rx.RATE = (width, height), rate, (rate, 1)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    try:
        time.sleep(3)
        for turn in range(1, LAUNCHES + 1) if "plain" in cases else ():
            one(turn, False)
        for turn in range(1, FOLDER_LAUNCHES + 1) if "folders" in cases else ():
            one(f"folders{turn}", True)
        if "two" in cases:
            two()
    finally:
        for c in cams:
            c.stop()
        mtx.kill()
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
