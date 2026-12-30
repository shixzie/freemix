"""The cases of replay_speed.sh."""
import collections, contextlib, glob, json, os, re, shutil, socket, sys, threading, time, urllib.request
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

LAUNCHES = int(os.environ.get("SPEED_LAUNCHES", "12"))
STORED = (101, 102)  # The worker that plays has these to store at the same time, as in a show.
SIZE = (1280, 720)
READ_US = 0  # So much longer slow_disk.c makes each read of the store.
LARGER = ((1280, 720, 30), (1920, 1080, 60))  # Shows of which a smaller one proves nothing.
DECK, CAM = 120, 101
MARK, MARK_WITHIN = b'FMXEND01', 2  # First bytes of a segment's end mark (pkgs/replay_io/format.blood), and the bound in seconds.
SPEEDS = ((100, 1, 1), (50, 2, 1), (200, 1, 2))  # percent, times each picture is shown, step between pictures


# ------------------------------------------------------------------ what a run is
# Two raw cameras of 1280x720 at 30 are 222 MB/s, which not every disk takes. A run may be smaller, and then says so.

def take(show, read_us=0):
    """`show` is WIDTHxHEIGHT@RATE, or empty for the size and rate that the script has by itself."""
    global SIZE, READ_US
    if show:
        found = re.fullmatch(r"(\d+)x(\d+)@(\d+)", show)
        if not found:
            raise SystemExit(f"a show is WIDTHxHEIGHT@RATE, such as 640x360@30, not {show}")
        width, height, rate = map(int, found.groups())
        SIZE, rx.FPS, rx.RATE = (width, height), rate, (rate, 1)
    READ_US = read_us


def named(case, read_us=None):
    """The name of a case with the size, the rate and the added time that it is run with."""
    us = READ_US if read_us is None else read_us
    return f"{case} {SIZE[0]}x{SIZE[1]}@{rx.FPS}" + (f" +{us / 1000:g}ms" if us else "")


def writes(width, height, rate, cameras):
    """MB/s of raw pictures and two channels of sound."""
    return (width * height * 4 * rate + 48000 * 2 * 4) * cameras / 1e6


def note(rows):
    """Says what a run judges and what it does not. `rows` are (name, what it judges[, (width, height, rate, cameras)])."""
    for name, judges, *form in rows:
        width, height, rate, cameras = form[0] if form else (*SIZE, rx.FPS, len(STORED))
        mine = writes(width, height, rate, cameras)
        larger = [f"{w}x{h}@{r} ({writes(w, h, r, cameras):.0f} MB/s)" for w, h, r in LARGER if writes(w, h, r, cameras) > mine]
        print(f"NOTE {name}: judges {judges}. {cameras} stored camera{'s' * (cameras > 1)} write{'s' * (cameras == 1)} {mine:.0f} MB/s"
              + (f"; this says nothing of {' or '.join(larger)}." if larger else "."), flush=True)
    with open(f"{rx.WORK}/form", "w") as f:  # The script's last line has it too.
        f.write("; ".join(row[0] for row in rows))


@contextlib.contextmanager
def longer_reads(d, below, read_us):
    """A daemon that is started in this has slow_disk.c in front of its reads below that folder."""
    more = {}
    if read_us:
        with open(d.dir + "/gate", "wb") as f:
            f.write(bytes(16))
        more = dict(LD_PRELOAD=rx.WORK + "/slow_disk.so", SLOW_ROOT=below, SLOW_SEE=below, SLOW_GATE=d.dir + "/gate", SLOW_LOG=d.dir + "/calls", SLOW_READ=str(read_us))
    os.environ.update(more)
    try:
        yield
    finally:
        for k in more:
            del os.environ[k]


def shim_calls(d):
    """(name, thread, begin, end, path) of every call that slow_disk.c logged, in seconds of the monotonic clock."""
    for line in open(d.dir + "/calls", errors="replace"):
        word = line.rstrip("\n").split(" ", 4)
        if len(word) == 5 and word[2].isdigit() and word[3].isdigit():
            yield word[0], word[1], int(word[2]) / 1e9, int(word[2]) / 1e9 + int(word[3]) / 1e6, word[4]


def were_longer(name, d, read_us, plays):
    """A shim that does nothing makes a run on a quick disk look like one on a slow disk. `plays` are (begin, end) on the
    monotonic clock: in each of them the deck must have read files of its camera, and each read must have taken longer."""
    if read_us:
        reads = [(a, b - a) for op, _, a, b, path in shim_calls(d) if op == "read" and os.path.basename(path).startswith(f"c{CAM}-s")]
        took = [[t for a, t in reads if begin <= a < end] for begin, end in plays]
        least = min((t for play in took for t in play), default=0)
        rx.check(f"{name}: the shim made each read of input {CAM} in a play {read_us / 1000:g} ms longer", all(took) and least >= read_us / 1e6 - 1e-6,
                 f"{[len(play) for play in took]} reads in the plays, the shortest {least * 1000:.1f} ms")


class Daemon(rx.Daemon):
    def launch(self):
        if "--record-program" not in self.args:
            path = self.bundle + "/project.json"
            whole = json.load(open(path))
            p = whole["project"]
            row = json.loads(json.dumps(next(i for i in p["inputs"] if i["id"]["value"] == 1)))
            strip = json.loads(json.dumps(next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)))
            row.update(id={"value": DECK}, name="Replay A", kind="Replay")
            strip["input"] = {"value": DECK}
            p["inputs"].append(row)
            p["input_audio_strips"].append(strip)
            p["settings"]["video"].update(dims={"width": SIZE[0], "height": SIZE[1]})
            p["replay"].update(sources=[{"value": c} for c in STORED], retention_seconds=20)
            json.dump(whole, open(path, "w"))
            self.tcp, = rx.ports(1)
            self.args += ["--vmix-listen", f"127.0.0.1:{self.tcp}", "--vmix-tcp-role", "operator", "--allow-replay", "102", "--replay-max-mib", "10240", "--record-program", f"{self.dir}/rec/program.mp4", "--record-on-start"]
        with longer_reads(self, f"{self.dir}/store", READ_US):
            super().launch()

    def switch(self, what, **body):
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/switch/{what}", json.dumps(dict(body, idempotency_key=f"speed-{what}")).encode(),
                                     {"Authorization": f"Bearer {rx.OPERATOR}", "Content-Type": "application/json"})
        urllib.request.urlopen(ask, timeout=10).read()


    def report(self):
        """Ticks of the show that found nothing of a playing deck, and the pictures that the recorder of Program repeated."""
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/media/status", headers={"Authorization": f"Bearer {rx.OPERATOR}"})
        m = json.loads(urllib.request.urlopen(ask, timeout=10).read())
        return m["replay"].get("empty_deck_ticks"), sum(r.get("repeated") or 0 for r in m["destinations"] if r["kind"] == "recorder")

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


def one(turn):
    if shutil.disk_usage(rx.WORK).free < 14 << 30:
        raise SystemExit("replay_speed needs 14 GiB of free disk")
    d, marks, name = Daemon(turn), None, named(turn)
    try:
        time.sleep(4)
        end = time.time() + 40
        while d.cli("replay", "capture-last", 5).returncode != 0:
            if time.time() > end:
                print(d.last.stderr[-300:], open(d.log).read()[-1500:])
                raise SystemExit("no event could be captured")
            time.sleep(0.5)
        # An input shows its first picture for a while and then catches up. That is not what is judged here.
        time.sleep(6)
        d.do("replay", "capture-last", 5)
        known = {e["id"] for e in d.status()["events"]}
        event = max(known)
        d.do("replay", "cue", DECK, event, "--angle", CAM)
        d.switch("preview", input=DECK)
        d.switch("cut")
        marks, saves, plays = Marks(d.dir), [], []
        before = d.report()
        for percent, times, step in SPEEDS:
            d.do("replay", "cue", DECK, event, "--angle", CAM)
            time.sleep(0.4)
            d.do("replay", "play", DECK, "--speed", percent) if percent <= 100 else d.fast(percent // 100)
            # Somebody saves another event while this one is on the air.
            begun, since = time.time(), time.monotonic()
            time.sleep(1)
            saved = time.time()
            d.do("replay", "capture-last", 5)
            now = {e["id"] for e in d.status()["events"]}
            rx.check(f"{name}: an event saved during the play at {percent} % is there when the answer comes", len(now - known) == 1, f"{len(known)} before, {len(now)} after")
            known = now
            saves.append(time.time() - saved)
            time.sleep(max(0, begun + 5 * 100 / percent + 0.7 - time.time()))
            plays.append((since, since + 5 * 100 / percent))
        after = d.report()
        # A recorder that repeats pictures says that the show itself was late: then the number is only told.
        if after[1] == before[1] or after[0] is None:
            rx.check(f"{name}: the show found a tick of the deck each time", after[0] == 0, f"{after[0]} empty ticks")
        else:
            print(f"  {name}: {after[0]} ticks of the show found nothing of the deck; not judged, the recorder repeated {after[1] - before[1]} pictures meanwhile", flush=True)
        marks.stop()
        rx.check(f"{name}: every stored segment has its end mark within {MARK_WITHIN} s, also during a play", len(marks.lags) >= 26 and not marks.open and max(marks.lags.values()) <= MARK_WITHIN,
                 f"{len(marks.lags)} segments, longest {max(marks.lags.values(), default=0):.3f} s; an event saved and listed meanwhile took {max(saves) * 1000:.0f} ms at most, with two starts of the CLI")
        rx.check(f"{name}: the daemon ends in order", d.stop() == 0)
        m = d.session()
    finally:
        if marks:
            marks.over = True
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)  # 7 GB of pictures.
    were_longer(name, d, READ_US, plays)
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): whole_film(f"{d.dir}/rec/{f['file']}") for f in m["files"]}
    live = [n[1] for n in rx.file_numbers(files[CAM]) if n]
    program = [n[1] for n in rx.file_numbers(files["Program"]) if n and n[0] == CAM]
    plays, begin = [], 0
    for i in range(1, len(program) + 1):
        if i == len(program) or program[i] < program[i - 1]:
            if program[i - 1] > program[begin]:
                plays.append(program[begin:i])
            begin = i
    if not rx.check(f"{name}: Program has all three plays", len(plays) == len(SPEEDS), f"{[len(p) for p in plays]}"):
        return
    for shown, (percent, times, step) in zip(plays, SPEEDS):
        count, odd, same = judge(shown, live, times, step)
        rx.check(f"{name}: at {percent} % every picture is shown as often as it should", same and count > 2 * rx.FPS * times // step,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")


JUDGES = "the pictures of plays at 50, 100 and 200 %, an event saved during each and the segments' end marks"


def main():
    take(os.environ.get("SPEED_SHOW", ""), int(os.environ.get("SPEED_READ_US", "0")))
    what = [(named("speed"), JUDGES)]
    note(what)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    try:
        time.sleep(3)
        for turn in range(1, LAUNCHES + 1):
            one(f"speed{turn}")
    finally:
        for c in cams:
            c.stop()
        mtx.kill()
    note(what)
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
