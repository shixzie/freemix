"""The cases of replay_speed.sh."""
import collections, glob, json, os, shutil, socket, sys, threading, time, urllib.request

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

LAUNCHES = int(os.environ.get("SPEED_LAUNCHES", "12"))
STORED = (101, 102)  # The worker that plays has these to store at the same time, as in a show.
SIZE = tuple(map(int, os.environ.get("SPEED_SIZE", "1280x720").split("x")))  # A smaller one only tries the script on a slow build.
DECK, CAM = 120, 101
MARK, MARK_WITHIN = b'FMXEND01', 2  # First bytes of a segment's end mark (pkgs/replay_io/format.blood), and the bound in seconds.
HOLD = os.environ.get("SPEED_HOLD") == "1"  # To see that the last play's checks can fail: it is held for a second.
SOUND_APART_MS = 100  # Between the first new picture and the first sound of a play.
SPEEDS = ((100, 1, 1), (50, 2, 1), (200, 1, 2))  # percent, times each picture is shown, step between pictures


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
        super().launch()

    def switch(self, what, **body):
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/switch/{what}", json.dumps(dict(body, idempotency_key=f"speed-{what}")).encode(),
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


def heard(program, camera, start, first, frames):
    """A play's sound on Program against the camera's file, from the picture `start` of one and `first` of the other."""
    hz, x, y = rx.CAMS[CAM], rx.sound(program), rx.sound(camera)
    # A deck that stands is silent, so the tone tells when the sound began.
    began = next((i for i in range(max(0, start - 15) * 1600, (start + 15) * 1600, 240) if rx.tone(x[i:i + 240], hz) > rx.TONE_PEAK / 2), None)
    if began is None:
        return None
    pairs = []
    for i in range(3 * 1600, (frames - 3) * 1600 - 960, 960):
        pairs.append(tuple(rx.wave(part[at * 1600 + i:at * 1600 + i + 960], hz) for part, at in ((x, start), (y, first))))
    # Sound and picture may be apart by the same time all along. Left out or repeated sound changes that time.
    shift = sum(a * b.conjugate() for a, b in pairs)
    shift /= abs(shift) or 1
    other = max(rx.tone(x[(start + 3) * 1600:(start + frames - 3) * 1600], v) for c, v in rx.CAMS.items() if c != CAM)
    return began / 48 - start * 1000 / rx.FPS, len(pairs), max(abs(a - b * shift) for a, b in pairs), min(abs(a) for a, _ in pairs), other


def play_recorded(d, saved):
    """Plays the 5 s before `saved` once more, now from the camera's file that is still being recorded."""
    m = d.session()
    at = rx.number(m["start_timecode"]) + round((saved - m["start_unix_ms"] / 1000 - 5.5) * rx.FPS)
    known = {e["id"] for e in d.status()["events"]}
    r = d.do("replay", "capture-recorded", m["session"], rx.label(at), rx.label(at + 5 * rx.FPS), "--inputs", CAM, "--name", "recorded")
    new = [e for e in d.status()["events"] if e["id"] not in known]
    if not rx.check("an event is made of the file that is still being recorded", r.returncode == 0 and len(new) == 1, r.stderr[-200:]):
        return
    d.do("replay", "cue", DECK, new[0]["id"], "--angle", CAM)
    time.sleep(1.5)
    d.do("replay", "play", DECK, "--speed", 100)
    if HOLD:
        time.sleep(2)
        d.do("replay", "pause", DECK)
        time.sleep(1)
        d.do("replay", "play", DECK, "--speed", 100)
    time.sleep(6)


def one(turn):
    if shutil.disk_usage(rx.WORK).free < 14 << 30:
        raise SystemExit("replay_speed needs 14 GiB of free disk")
    d, marks = Daemon(f"speed{turn}"), None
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
        first_saved = time.time()
        known = {e["id"] for e in d.status()["events"]}
        event = max(known)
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
        if turn == 1:
            play_recorded(d, first_saved)
        rx.check(f"{turn}: the daemon ends in order", d.stop() == 0)
        m = d.session()
    finally:
        if marks:
            marks.over = True
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)  # 7 GB of pictures.
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): f"{d.dir}/rec/{f['file']}" for f in m["files"]}
    live = [(i, n[1]) for i, n in enumerate(rx.file_numbers(files[CAM])) if n]
    program = [(i, n[1]) for i, n in enumerate(rx.file_numbers(files["Program"])) if n and n[0] == CAM]
    plays, begin = [], 0
    for i in range(1, len(program) + 1):
        if i == len(program) or program[i][1] < program[i - 1][1]:
            if program[i - 1][1] > program[begin][1]:
                plays.append(program[begin:i])
            begin = i
    # The one of a recorded file comes last, and only in the first launch.
    cases = [("the store", *s) for s in SPEEDS] + [("a file that was still being recorded", 100, 1, 1)] * (turn == 1)
    if not rx.check(f"{turn}: Program has all {len(cases)} plays", len(plays) == len(cases), f"{[len(p) for p in plays]}"):
        return
    for play, (source, percent, times, step) in zip(plays, cases):
        shown = [n for _, n in play]
        count, odd, same = judge(shown, [n for _, n in live], times, step)
        rx.check(f"{turn}: from {source} at {percent} % every picture is shown as often as it should", same and count > 60 * times // step,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")
    if turn == 1:
        # From the last time that the deck showed its first picture to the first time that it showed its last one.
        start = next(a[0] for a, b in zip(play, play[1:]) if b[1] != shown[0])
        end = next(i for i, n in play if n == shown[-1])
        got = heard(files["Program"], files[CAM], start, max(i for i, n in live if n == shown[0]), end - start)
        if rx.check(f"{turn}: a recorded file is heard when it plays", got is not None):
            late, count, apart, least, other = got
            rx.check(f"{turn}: its sound begins with its pictures", abs(late) <= SOUND_APART_MS, f"{late:.0f} ms after them, at most {SOUND_APART_MS} apart")
            rx.check(f"{turn}: its sound is the file's, whole and as loud", apart < 0.02 and count > 200, f"{count} pieces of 20 ms, differ by {apart:.4f} at most of {rx.TONE_PEAK}, least tone {least:.3f}")
            rx.check(f"{turn}: no other camera is heard in it", other < 0.005, f"{other:.4f}")


def main():
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    try:
        time.sleep(3)
        for turn in range(1, LAUNCHES + 1):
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
