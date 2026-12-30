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
LIMIT_MS = 440  # More than the 400 ms that the worker may wait for one folder in a second while it is behind.
# In `two` one thread does all the reads of both decks and stores the camera's pictures as well. So the reads must take more
# than LIMIT_MS of a second and far less than all of it, or the worker is behind and rightly refuses them.
AIM_MS, MOST_MS, SLEEP_US = 600, 800, 100  # The last is what a sleep takes on top of what was asked for.
READ_US = 0  # So much longer each read takes for both in `two`. added_time() sets it.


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
        with rs.longer_reads(self, f"{self.dir}/disks", READ_US):
            super().launch()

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


def reads_a_second():
    """Of both decks. The library reads 128 KiB and then as much as it has, until it has the picture; its sound is one more."""
    room, reads = 128 << 10, 1
    while room < rs.SIZE[0] * rs.SIZE[1] * 4:
        room, reads = room * 2, reads + 1
    return 2 * rx.FPS * (reads + 1)


def added_time(asked):
    """Sets READ_US to what was asked for, or else to what this size and rate need, and says what that comes to."""
    global READ_US
    each = reads_a_second()
    READ_US = int(asked) if asked else (AIM_MS * 1000 // each - SLEEP_US) // 100 * 100
    sum_ms = each * (READ_US + SLEEP_US) / 1000
    if READ_US and not LIMIT_MS < sum_ms <= MOST_MS:
        raise SystemExit(f"FOLDERS_READ_US={READ_US} makes the {each} reads of a second take {sum_ms:.0f} ms, which must be over {LIMIT_MS} and at most {MOST_MS}. "
                         "Without it the script takes the time that fits")
    if READ_US:
        print(f"NOTE {named()}: {each} reads a second are expected, {each // 2 // rx.FPS - 1} for a picture and 1 for its sound, "
              f"each {READ_US / 1000:g} ms longer: {sum_ms:.0f} ms in each second", flush=True)


def named():
    return rs.named("two", READ_US)


READING = []  # What the measured reads say about a red `two`.


def how_to_read(ms, count):
    """The printed sums lack the reads that were refused, so they are low whoever is to blame. What tells is how long all the
    expected reads would have taken at the measured time for each: one thread has 1000 ms in a second, for the pictures it
    stores too."""
    if not all(count):
        return f"{named()}: a second of the play has no read at all, so these reads do not say whether the thread had room"
    whole = [round(a / n * reads_a_second()) for a, n in zip(ms, count)]
    most = max(whole)
    if most <= 800:
        says = "the thread had room, so a refused read or a lost picture speaks against the product"
    elif most <= 900:
        says = "the thread had little room: repeat a red run before anybody judges it"
    else:
        says = "one thread cannot do that here, so a red run says nothing about the product: repeat it on a quiet machine or with a smaller show"
    return f"{named()}: all {reads_a_second()} reads would have taken {whole} ms in the seconds of the play; {says}"


def were_slow(d, begun):
    """How long the reads below the decks' folder took in each second of the play, by the shim's log."""
    ms, count = [0.0] * (PLAY - 2), [0] * (PLAY - 2)
    for op, _, start, end, path in rs.shim_calls(d):
        if op == "read" and path.startswith(f"/{rs.CAM}/") and 0 <= start - begun < len(ms):
            ms[int(start - begun)] += (end - start) * 1000
            count[int(start - begun)] += 1
    rx.check(f"{named()}: the reads of the decks took more than {LIMIT_MS} ms in each second", min(ms) > LIMIT_MS,
             f"{[round(x) for x in ms]} ms in {count} reads, and {reads_a_second()} were expected")
    READING.append(how_to_read(ms, count))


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
        rx.check(f"{named()}: camera {c} was recorded meanwhile without losing a picture", lost == 0 and len(rows) >= (PLAY - 1) * rx.FPS, f"{len(rows)} pictures, {lost} missing")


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
        rx.check(f"{named()}: the daemon ends in order", d.stop() == 0)
        m = d.session()
        none_lost(d)
    finally:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        shutil.rmtree(f"{d.dir}/store", ignore_errors=True)
        shutil.rmtree(d.disks, ignore_errors=True)
    no_blame(named(), d)
    rs.were_longer(named(), d, READ_US, [(begun, begun + PLAY)])
    if READ_US:
        were_slow(d, begun)
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): whole_film(f"{d.dir}/rec/{f['file']}") for f in m["files"]}
    live = [n[1] for n in rx.file_numbers(files[rs.CAM]) if n]
    plays = plays_in([n[1] for n in rx.file_numbers(files["Program"]) if n and n[0] == rs.CAM])
    if not rx.check(f"{named()}: Program has both plays", len(plays) == 2, f"{[len(p) for p in plays]}"):
        return
    for name, shown in zip(("the first deck", "the second deck"), plays):
        count, odd, same = rs.judge(shown, live, 1, 1)
        rx.check(f"{named()}: {name} shows every picture once", same and count > (PLAY / 2 - 1.5) * rx.FPS,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")


def one(turn):
    """A launch of replay_speed.py, whose cameras have folders of their own."""
    rs.Daemon = Daemon
    try:
        rs.one(f"folders{turn}")
    finally:
        shutil.rmtree(Daemon.last_one.disks, ignore_errors=True)  # As much as the store.
    no_blame(rs.named(f"folders{turn}"), Daemon.last_one)


def main():
    cases = sys.argv[1:]
    if not cases or set(cases) - {"one", "two"}:
        raise SystemExit("usage: replay_folders.py CASE...   CASE = one | two")
    rs.take(SHOW)
    if "two" in cases:
        added_time(os.environ.get("FOLDERS_READ_US", ""))
    timed = f"that two decks may read for more than {LIMIT_MS} ms in each second from a folder that is recorded"
    plain = "two decks that play from a folder that is recorded, and not how long they may read, for no read is made longer"
    what = [(named(), timed if READ_US else plain)] if "two" in cases else []
    what += [(rs.named("one"), rs.JUDGES + ", with a folder for each camera")] if "one" in cases else []
    rs.note(what)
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
    rs.note(what)
    for line in READING:
        print("NOTE " + line, flush=True)
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


if __name__ == "__main__":
    main()
