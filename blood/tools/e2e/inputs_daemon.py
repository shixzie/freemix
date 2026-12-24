"""The cases of inputs_daemon.sh. Every picture of the movie and every slide says which one it is (schedule_media.py)."""
import json, os, subprocess, sys, time, urllib.error, urllib.request

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import H, W, picture, read_pictures
from schedule_restart import check, note, ports

WORK, BIN, FPS = os.environ["FM_WORK"], os.environ["FM_BIN"], 30
MOVIE, FEED, SLIDES, FRAMES, HOLD = 50, 60, 70, 1200, 20


def ffmpeg(frames, *out):
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-", *out], input=b"".join(frames), check=True)


def build():
    bundle = WORK + "/inputs.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets/slides")
    ffmpeg((picture(9, n) for n in range(FRAMES)), "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-g", "12", "-pix_fmt", "yuv420p", bundle + "/assets/movie.mp4")
    for n in range(1, 6):
        ffmpeg([picture(20 + n, 0)], "-vf", "scale=in_range=tv:out_range=pc,format=rgb24", "-frames:v", "1", bundle + "/assets/slides/s%d.png" % n)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    row.update(id={"value": MOVIE}, name="Movie", kind={"Media": {"asset_uri": "asset://movie.mp4"}})
    strip["input"] = {"value": MOVIE}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Daemon(show.Daemon):
    def __init__(self, bundle):
        show.BUNDLE = bundle
        super().__init__()
        self.serial = 0

    def must(self, *words):
        r = self.cli(*words)
        check(" ".join(words)[:110], r.returncode == 0, (r.stderr or r.stdout).strip()[:300] if r.returncode else "")
        return r.stdout

    def switch(self, what, **body):
        self.serial += 1
        q = urllib.request.Request("http://127.0.0.1:%d/api/switch/%s" % (self.http, what), json.dumps(dict(body, idempotency_key="in-%d" % self.serial)).encode(),
                                   {"Authorization": "Bearer " + show.OPERATOR, "Content-Type": "application/json"})
        urllib.request.urlopen(q, timeout=10).read()

    def take(self, number):
        try:
            self.switch("preview", input=number)
        except urllib.error.HTTPError as e:
            # The last cut may have left it there.
            note("preview %d: %d %s" % (number, e.code, e.read().decode()[:160]))
        self.switch("cut")


def runs(pictures):
    """[what, how many pictures] for each unbroken row of equal pictures."""
    out = []
    for p in pictures:
        if out and out[-1][0] == p:
            out[-1][1] += 1
        else:
            out.append([p, 1])
    return out


def main():
    d = Daemon(build())
    d.must("playlist", "set", "off", "1:%d:60:cut:media" % MOVIE)
    d.must("input", "add", str(FEED), "Feed", "program-feed")
    d.must("input", "add", str(SLIDES), "Slides", "slideshow:asset://slides:hold=%d:transition=cut:loop=on" % HOLD)
    d.must("playlist", "start")
    time.sleep(2)
    d.must("input", "freeze", str(MOVIE))
    time.sleep(2)
    d.must("input", "unfreeze", str(MOVIE))
    time.sleep(2)
    d.take(FEED)
    time.sleep(2)
    d.take(MOVIE)
    time.sleep(1.5)
    d.take(SLIDES)
    time.sleep(HOLD / FPS * 8)
    # On air the list gets another order and loses two slides.
    d.must("input", "replace", str(SLIDES), "slides:asset://slides/s4.png,asset://slides/s2.png,asset://slides/s5.png:hold=%d:transition=cut:loop=on" % HOLD)
    time.sleep(HOLD / FPS * 8)
    d.p.terminate()
    check("the daemon ends", d.p.wait(30) == 0, d.p.returncode)

    got = read_pictures(d.record)
    rows = runs(got)
    note("%d pictures: %s" % (len(got), " ".join("%s%s" % ("-" if p is None else "%d/%d" % p, "" if n == 1 else "x%d" % n) for p, n in rows if n > 3 or p is None or p[0] > 9)[:900]))
    movie = [(i, p[1]) for i, p in enumerate(got) if p and p[0] == 9]
    check("the movie never goes back", all(b[1] >= a[1] for a, b in zip(movie, movie[1:])))
    held = [(p, n) for p, n in rows if p and p[0] == 9 and n > 20]
    check("it stood still twice: while frozen, and while Program showed itself", len(held) == 2, held)
    if len(held) == 2:
        frozen, feed = held
        check("frozen for the time it was asked for", 55 <= frozen[1] <= 75, "%d pictures" % frozen[1])
        check("Program on itself holds its last picture for as long, whole and unchanged", 55 <= feed[1] <= 75, "%d pictures" % feed[1])
        # What comes after a hold, and how the movie moves around it.
        for name, (p, n) in (("the freeze", frozen), ("the feed", feed)):
            i = next(k for k in range(len(got)) if got[k] == p)
            before, after = got[max(0, i - 20):i], got[i + n:i + n + 20]
            smooth = lambda x: all(a and b and 0 <= b[1] - a[1] <= 2 for a, b in zip(x, x[1:]))
            check("around %s every picture is whole and in step" % name, smooth(before) and smooth(after), "%s … %s, then %s" % (before[-1], p, after[0]))
            check("after %s the movie is where it would have been, within two pictures" % name, after[0] and abs(after[0][1] - p[1] - n) <= 2, "%d pictures held, %d gone by" % (n, after[0][1] - p[1]))
    slides = [(p[0] - 20, n) for p, n in rows if p and p[0] > 20]
    note("slides: " + " ".join("%dx%d" % s for s in slides))
    middle = slides[1:-1]
    turn = next((i for i, (s, n) in enumerate(slides) if i and s != slides[i - 1][0] % 5 + 1), len(slides))
    first, second = slides[:turn], slides[turn:]
    check("the folder's slides come in the order of their names", len(first) >= 5, [s for s, _ in first])
    after = {4: 2, 2: 5, 5: 4}
    check("the new list goes on in its own order on air", len(second) >= 5 and all(after.get(a[0]) == b[0] for a, b in zip(second, second[1:])), [s for s, _ in second])
    check("each stays for %d pictures" % HOLD, all(n == HOLD for i, (_, n) in enumerate(slides) if 0 < i < len(slides) - 1 and i not in (turn - 1, turn)), [n for _, n in slides])
    begin = next((i for i, p in enumerate(got) if p and p[0] > 20), len(got))
    check("no broken or black picture from the movie to the end of the slides", None not in got[next(i for i, p in enumerate(got) if p):], sum(p is None for p in got[begin:]))


try:
    main()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS inputs_daemon")
sys.exit(bool(show.FAILED))
