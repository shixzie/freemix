"""The cases of slides_daemon.sh. A picture's top band says which one it is (schedule_media.py); below it is one flat grey."""
import json, os, re, socket, struct, subprocess, sys, time, zlib
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import hostile_wire
import schedule_restart as show
from inputs_daemon_kit import runs
from schedule_media import CELL, H, W, checksum, read_pictures
from schedule_restart import check, note

WORK, BIN, FPS, SLIDES = os.environ["FM_WORK"], os.environ["FM_BIN"], 30, 50
CANVAS = tuple(int(n) for n in os.environ.get("FM_SLIDES_CANVAS", "320x180").split("x"))


def png(rows, path):
    """Grey rows as a PNG, in one move, as a careful copy program writes it."""
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    data = b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", len(rows[0]), len(rows), 8, 0, 0, 0, 0)) + part(b"IDAT", zlib.compress(b"".join(b"\0" + r for r in rows), 1)) + part(b"IEND", b"")
    with open(path + ".part", "wb") as f:
        f.write(data)
    os.replace(path + ".part", path)
    return data


def grey(number):
    return 40 + number * 67 % 160


def numbered(number, path):
    value = (number >> 12) << 24 | (number & 0xfff) << 12 | checksum(number >> 12, number & 0xfff)
    band = b"".join((b"\xff" if value >> (31 - i) & 1 else b"\0") * CELL for i in range(32))
    return png([band] * 20 + [bytes([grey(number)]) * W] * (H - 20), path)


def build(name, config, fill):
    bundle = WORK + "/" + name + ".freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets/pics")
    fill(bundle + "/assets/pics")
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p, rate = whole["project"], {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": CANVAS[0], "height": CANVAS[1]}, rate=rate)
    row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    row.update(id={"value": SLIDES}, name="Slides", kind={"Slideshow": {"config": dict({"source": {"Folder": {"folder": "asset://pics"}}}, **config)}})
    strip["input"] = {"value": SLIDES}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["main_mix"] = {"desired_program": {"value": SLIDES}, "desired_preview": {"value": 2}}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Daemon(show.Daemon):
    def __init__(self, bundle, *more):
        show.BUNDLE = bundle
        self.pics = bundle + "/assets/pics/"
        super().__init__(*more)

    def ask(self, *words):
        r = self.cli(*words, "--json")
        return json.loads(r.stdout) if r.returncode == 0 else {}

    def must(self, *words):
        r = self.cli(*words)
        check(" ".join(words)[:110], r.returncode == 0, r.stderr.strip()[:300] if r.returncode else "")

    def page(self):
        return self.ask("page", str(SLIDES), "show")

    def until(self, what, good, limit=20):
        end = time.time() + limit
        while time.time() < end:
            got = self.page()
            if got and good(got):
                return got
            time.sleep(0.05)
        check(what, False, got)
        return got

    def small(self, at):
        """The picture of a page as a presenter's screen asks for it: its size, or None."""
        say = lambda kind, body: json.dumps({"Client": {"0": {kind: {"0": body}}}}).encode() + b"\n"
        with socket.create_connection(("127.0.0.1", self.control), timeout=10) as link, link.makefile("rb") as lines:
            link.sendall(b"Bearer " + show.OPERATOR.encode() + b"\n" + say("Handshake", {"protocol": hostile_wire.version(), "build": "x", "client_type": "Studio", "desired_role": "Operator", "resume_cursor": None}))
            asked = False
            while line := lines.readline():
                if not asked and b'"Snapshot"' in line[:200]:
                    asked = True
                    link.sendall(say("PagedPageRequest", {"request_id": "small", "input": SLIDES, "page": at, "thumbnail": True}))
                elif asked and b'"small"' in line:
                    size = re.search(rb'"Thumbnail":\{(?:"0":\{)?"width":(\d+),"height":(\d+)', line)
                    return size and (int(size[1]), int(size[2]))

    def told(self, turns):
        """Rows (pause before the turn, page). How long a client that only listens waits to hear of each page once the operator's
        order was accepted, in seconds. ConnectionError if the daemon ends the connection: silence is no answer."""
        def hear(lines, good):
            while line := lines.readline():
                if good(line):
                    return
            raise ConnectionError("the daemon ended the listener's connection")
        say = lambda kind, body: json.dumps({"Client": {"0": {kind: {"0": body}}}}).encode() + b"\n"
        waits = []
        with socket.create_connection(("127.0.0.1", self.control), timeout=10) as link, link.makefile("rb") as lines:
            link.sendall(b"Bearer " + show.VIEWER.encode() + b"\n" + say("Handshake", {"protocol": hostile_wire.version(), "build": "x", "client_type": "Studio", "desired_role": "Viewer", "resume_cursor": None}))
            hear(lines, lambda line: b'"Snapshot"' in line[:200])
            for pause, page in turns:
                time.sleep(pause)
                self.must("page", str(SLIDES), str(page))
                began = time.time()
                hear(lines, lambda line: b'"InputAvailability"' in line[:200] and b'"page":%d,' % (page - 1) in line)
                waits.append(time.time() - began)
        return waits

    def ticks(self):
        rows = {}

        def walk(v):
            if isinstance(v, dict):
                if "metric" in v and "subject" not in v:
                    rows.setdefault(v["metric"], v.get("value"))
                v = list(v.values())
            for x in v if isinstance(v, list) else ():
                walk(x)
        walk(self.ask("stats"))
        return rows

    def rss(self):
        with open("/proc/%d/status" % self.p.pid) as f:
            return int(re.search(r"VmRSS:\s+(\d+)", f.read()).group(1)) // 1024

    def end(self):
        self.p.terminate()
        check("the daemon ends", self.p.wait(60) == 0, self.p.returncode)
        return [p and p[0] << 12 | p[1] for p in read_pictures(whole_film(self.record))]


def alone(pictures, frames):
    """The names again, but only where no other slide is mixed in: read_pictures still knows a name with a fifth of the next one in it."""
    out = []
    for name, f in zip(pictures, frames):
        cells = [f[10 * W + i * CELL + CELL // 2] for i in range(32)]
        out.append(name if all(c < 12 or c > 243 for c in cells) else None)
    return out


def raw(path):
    out = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "scale=%d:%d:in_range=auto:out_range=full" % (W, H), "-pix_fmt", "gray", "-fps_mode", "passthrough",
                          "-f", "rawvideo", "-"], capture_output=True).stdout
    return [out[i:i + W * H] for i in range(0, len(out) - W * H + 1, W * H)]


def fades():
    """Every picture of a fade is as far between its two slides as its place says."""
    hold, over = 20, 10
    d = Daemon(build("fades", {"slide_frames": hold, "transition": "Fade", "transition_frames": over}, lambda at: [numbered(n, "%s/%d.png" % (at, n)) for n in (2, 9, 10, 11)]))
    time.sleep(9)
    got = d.end()
    frames = raw(d.record)
    got = alone(got, frames)
    level = [sum(sum(f[y * W + 40:y * W + 280]) for y in (60, 100, 140)) / 720 for f in frames]
    first = next(i for i, p in enumerate(got) if p)
    names = [r[0] for r in runs(got[first:]) if r[0]]
    check("natural order: 2, 9, 10, 11 and again", names[:8] == [2, 9, 10, 11] * 2, names[:9])
    worst, count = 0, 0
    starts = [i for i in range(first + 1, len(got)) if got[i] and got[i - 1] != got[i]]
    for at in starts[:-1]:
        name, before = got[at], got[at - over - 1]
        if not before or before == name:
            continue
        for k in range(1, over + 1):
            # The slide is whole at `at`; k pictures before that it lacks k of the fade's 11 steps.
            want = grey(name) + (grey(before) - grey(name)) * k / (over + 1)
            worst = max(worst, abs(level[at - k] - want))
        count += 1
    check("fades of %d frames, each picture at its share of the two" % over, count >= 6 and worst < 3.5, "%d fades, off by at most %.1f of 255" % (count, worst))
    whole = [r[1] for r in runs(got[first:])[2:-2] if r[0]]
    check("a slide stands alone for its %d frames" % hold, whole and set(whole) == {hold}, sorted(set(whole)))


def moves():
    """A white square on black: where it is and how wide says which part of the picture is shown."""
    size, left, top = 60, 130, 60
    square = [bytes(W)] * top + [bytes(left) + b"\xff" * size + bytes(W - left - size)] * size + [bytes(W)] * (H - top - size)
    hold = 90
    for name, motion in (("zoom", ((0, 0, 10000), (1000, 1000, 8000))), ("pan", ((0, 1000, 8000), (2000, 1000, 8000)))):
        focus = [dict(zip("xy", m[:2]), size=m[2]) for m in motion]
        d = Daemon(build(name, {"slide_frames": hold, "transition": "Cut", "transition_frames": 0, "motions": [{"from": focus[0], "to": focus[1]}]}, lambda at: png(square, at + "/a.png")))
        time.sleep(8)
        d.end()
        seen = []
        for f in raw(d.record):
            row = f[H // 2 * W:H // 2 * W + W]
            total = sum(row) / 255
            seen.append((sum(x * v for x, v in enumerate(row)) / 255 / total, total) if total > 10 else None)
        first = next(i for i, s in enumerate(seen) if s)
        # Where the move starts again the picture jumps back; take the second whole pass.
        jumps = [i for i in range(first + 5, len(seen)) if seen[i] and seen[i - 1] and abs(seen[i][0] - seen[i - 1][0]) + abs(seen[i][1] - seen[i - 1][1]) > 6]
        check("%s: it starts again every %d frames" % (name, hold), len(jumps) >= 2 and all(b - a == hold for a, b in zip(jumps, jumps[1:])), jumps)
        if len(jumps) < 2:
            continue
        worst = 0
        for k, (centre, wide) in enumerate(seen[jumps[0]:jumps[0] + hold]):
            t = k / (hold - 1)
            x, _, s = (a + (b - a) * t for a, b in zip(*motion))
            worst = max(worst, abs(wide - size * 10000 / s), abs(centre - ((left + size / 2 - 0.5) / W * 10000 - x) / s * W))
        check("%s: the square is where the move says, in every picture" % name, worst < 1.5, "off by at most %.2f pixels of %d" % (worst, W))


def shuffled():
    orders = []
    for turn in range(2):
        d = Daemon(build("shuffle%d" % turn, {"slide_frames": 5, "transition": "Cut", "transition_frames": 0, "random_order": True, "seed": 7}, lambda at: [numbered(n, "%s/%d.png" % (at, n)) for n in range(1, 13)]))
        time.sleep(11)
        orders.append([r[0] for r in runs(d.end()) if r[0]])
    a, b = orders
    passes = [a[i:i + 12] for i in range(0, len(a) - 11, 12)]
    check("shuffle: every pass has each of the 12 pictures once", len(passes) >= 4 and all(sorted(p) == list(range(1, 13)) for p in passes), passes[:2])
    check("shuffle: no picture follows itself and the passes differ", all(x != y for x, y in zip(a, a[1:])) and passes[0] != passes[1])
    check("shuffle: the same seed gives the same order", a[:40] == b[:40])


def thumbnails():
    d = Daemon(build("thumbs", {"slide_frames": 3000}, lambda at: [numbered(n, "%s/Guest %d.png" % (at, n)) for n in range(1, 4)]))
    d.until("three slides", lambda p: p["pages"] == 3)
    time.sleep(1)
    page = d.page()
    check("without a deck the page has the picture's name, and so has the next", (page["title"], page["next"]) == ("Guest 1", "Guest 2"), page)
    check("a presenter gets a small picture", bool(d.small(0)), d.small(0))
    d.must("input", "slide-pace", str(SLIDES), "thumbnails=off")
    time.sleep(0.5)
    check("none once they are off, and the name stays", d.small(0) is None and d.page()["title"] == "Guest 1")
    d.must("input", "slide-pace", str(SLIDES), "thumbnails=auto")
    time.sleep(0.5)
    check("and again", bool(d.small(0)))
    names = [s["name"] for s in d.ask("page", str(SLIDES), "list")["slides"]]
    check("the list names all three", names == ["Guest 1", "Guest 2", "Guest 3"], names)
    d.end()


def followed():
    """Somebody who only listens hears of a turned page at once, not with the report of each second."""
    d = Daemon(build("followed", {"slide_frames": 1000000, "transition": "Cut", "transition_frames": 0}, lambda at: [numbered(n, "%s/%d.png" % (at, n)) for n in range(1, 9)]))
    d.until("the pages are there", lambda p: p["pages"] == 8)
    # What is heard with the regular report sets the next turn's place in that report's second. Ten different pauses spread the
    # turns over the whole second, so without a report of its own about every other one waits longer than half of it.
    turns = [(0.05 + 0.1 * n, page) for n, page in enumerate([2, 5, 3, 8, 1, 4, 7, 2, 6, 3])]
    waits, why = [], ""
    try:
        # Two listeners: the daemon ends a session that says nothing for 15 s.
        for part in (turns[:5], turns[5:]):
            waits += d.told(part)
    except OSError as error:
        why = "%s: %s" % (type(error).__name__, error)
    check("ten turns, each told within half a second", len(waits) == 10 and max(waits) < 0.5, "%s ms %s" % ([round(w * 1000) for w in waits], why))
    d.end()


def big():
    """10,000 pictures against 10: start and memory; then the folder changes on air."""
    hold, cost = 45, {}
    config = {"slide_frames": hold, "transition": "Fade", "transition_frames": 10}
    for count in (10, 10000):
        # Even numbers, so that there is room between them.
        bundle = build("big%d" % count, config, lambda at: [numbered(n * 2, "%s/p%d.png" % (at, n * 2)) for n in range(1, count + 1)])
        began = time.time()
        d = Daemon(bundle)
        page = d.until("%d pages" % count, lambda p: p["pages"] == count)
        ready = time.time() - began
        time.sleep(6)
        cost[count] = (ready, d.rss())
        note("%d pictures: all are known %.2f s after the start; resident %d MiB" % (count, ready, d.rss()))
        if count == 10:
            d.end()
    check("10,000 pictures start within a second of 10", cost[10000][0] - cost[10][0] < 1, "%.2f s more" % (cost[10000][0] - cost[10][0]))
    check("and take less than 40 MiB more", cost[10000][1] - cost[10][1] < 40, "%d MiB more" % (cost[10000][1] - cost[10][1]))
    tail = d.ask("page", str(SLIDES), "list", "9990")
    check("the last page of the list", tail["slides"][-1] == {"page": 10000, "name": "p20000", "image": "asset://pics/p20000.png"} and tail["next_page"] is None and len(tail["slides"]) == 11, tail["slides"][-1])
    check("a set this large has names instead of small pictures", d.small(d.page()["on_air"] - 1) is None and d.page()["title"].startswith("p"))
    before = d.ticks()

    def change(what, act, good):
        """Changes the folder in the middle of a slide and says how long the show took to know."""
        at = d.page()
        act(at)
        began = time.time()
        d.until(what, good, 15)
        note("%s: known after %.1f s, on page %d" % (what, time.time() - began, d.page()["on_air"]))
        return at

    here = lambda p: int(p["title"][1:])
    # 1: a picture between the one on air and those that follow.
    new = {}

    def add(p):
        new["at"] = here(p) + 21
        numbered(new["at"], d.pics + "p%d.png" % new["at"])
    change("a new picture", add, lambda p: p["pages"] == 10001)
    # 2: another picture under a name that is 12 slides ahead.
    def swap(p):
        new["old"] = here(p) + 24
        numbered(30000, d.pics + "p%d.png" % new["old"])
    swap(d.page())
    # 3: a file that is still being copied when its turn comes near, and whole some seconds later.
    whole = numbered(new["at"] + 2, WORK + "/late.png")
    new["late"] = new["at"] + 2
    with open(d.pics + "p%d.png" % new["late"], "wb") as f:
        f.write(whole[:len(whole) // 2])
    half = d.until("a half copied picture", lambda p: p["pages"] == 10002, 15)
    time.sleep(6)
    note("p%d was half there when p%d was on air, and is whole at p%d" % (new["late"], here(half), here(d.page())))
    with open(d.pics + "p%d.png" % new["late"], "wb") as f:
        f.write(whole)
    # Up to where all three were on air.
    d.until("the show reaches them", lambda p: here(p) >= new["old"] + 2, 60)
    # 4: the picture on air goes, and a hundred others.
    gone = d.until("a slide of its own", lambda p: True)
    name = here(gone)
    for n in [name] + list(range(18000, 18200, 2)):
        os.remove(d.pics + "p%d.png" % n)
    d.until("101 pictures are gone", lambda p: p["pages"] == 9901, 15)
    time.sleep(5)
    after = d.ticks()
    note("work p99 %.1f ms, max %.1f ms of %.1f; resident %d MiB" % (after["show.work_p99"] / 1000, after["show.work_max"] / 1000, after["show.budget"] / 1000, d.rss()))
    lost = after["show.late"] - before["show.late"], after["show.skipped"] - before["show.skipped"]
    check("no late and no skipped tick while the folder changed", lost == (0, 0), lost)
    got = d.end()
    got = alone(got, raw(d.record))
    got = got[next(i for i, p in enumerate(got) if p):]
    seen = [r for r in runs(got) if r[0]]
    order = [r[0] for r in seen]
    want = [n for n in range(2, order[-1] + 1) if n % 2 == 0 or n in (new["at"], new["late"])]
    want = [30000 if n == new["old"] else n for n in want]
    check("the new, the changed and the late picture came in their places, and nothing twice or left out", order == want, [n for n in order if n not in want] + [n for n in want if n not in order] or "%d slides" % len(order))
    check("the removed picture stood for its time", any(r[0] == name and hold <= r[1] <= hold + 11 for r in seen), [r for r in seen if r[0] == name])
    stands = [r[1] for r in seen[1:-1] if r[0] != name]
    check("every other slide stood for its time", set(stands) == {hold}, [r for r in seen[1:-1] if r[0] != name and r[1] != hold])
    check("nothing but fades between slides", all(r[1] <= 10 for r in runs(got) if not r[0]), max([r[1] for r in runs(got) if not r[0]] or [0]))


try:
    for case in [big] if os.environ.get("FM_SLIDES") == "big" else [fades, moves, shuffled, thumbnails, followed, big]:
        print("  == " + case.__name__, flush=True)
        case()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS slides_daemon")
sys.exit(bool(show.FAILED))
