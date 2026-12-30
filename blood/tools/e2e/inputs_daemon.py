"""The cases of inputs_daemon.sh. Every picture of the movie and every slide says which one it is (schedule_media.py)."""
import json, os, subprocess, sys, time, urllib.error, urllib.request
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from delay_kit import FPS, WORK, coded, movie_bundle
from inputs_daemon_kit import freeze_offsets, freeze_track, runs, smooth
from schedule_media import H, W, picture, read_pictures, read_sound
from schedule_restart import check, note

MOVIE, FEED, SLIDES, FRAMES, HOLD = 50, 60, 70, 1200, 20
MOVED, FEWER = [3, 1, 5, 2, 4], [4, 2, 5]


def build():
    movie = WORK + "/movie.mp4"
    coded(9, FRAMES, movie, sound=freeze_track(FRAMES))
    bundle = movie_bundle("inputs", {"Media": {"asset_uri": "asset://movie.mp4"}}, movie, MOVIE)
    os.makedirs(bundle + "/assets/slides")
    for n in range(1, 6):
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H),
                        "-i", "-", "-vf", "scale=in_range=tv:out_range=pc,format=rgb24", "-frames:v", "1", bundle + "/assets/slides/s%d.png" % n],
                       input=picture(20 + n, 0), check=True)
    return bundle


def judge_freeze(path, pictures, first, resume):
    data = subprocess.check_output(["ffprobe", "-v", "error", "-show_entries", "frame=media_type,best_effort_timestamp_time,nb_samples", "-of", "json", path])
    video, audio = [], []
    for f in json.loads(data)["frames"]:
        t = round(float(f["best_effort_timestamp_time"]) * 48000)
        if f["media_type"] == "video":
            video.append(t)
        elif f["media_type"] == "audio":
            audio.append((t, f["nb_samples"]))
    if not check("picture timestamps increase and sound samples are contiguous across the freeze",
                 len(video) == len(pictures) > resume + 45 and len(audio) > 1 and all(b > a for a, b in zip(video, video[1:]))
                 and all(t + n == u for (t, n), (u, _) in zip(audio, audio[1:]))):
        return
    # The first sample need not have the same timestamp as the first picture.
    edge, offsets = freeze_offsets(read_sound(path), [v - audio[0][0] for v in video], pictures, first, resume)
    check("silent during the freeze, sound returns within 20 ms of the first moving picture",
          edge is not None and abs(edge) <= 960, "no release" if edge is None else "%.3f ms" % (edge / 48))
    check("resumed source pulses stay within 20 ms of their numbered pictures",
          len(offsets) >= 2 and all(abs(v) <= 960 for v in offsets), "ms %s" % [round(v / 48, 3) for v in offsets])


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


def judge_slides(slides):
    """`slides` is (slide, pictures) in the order of the recording: the folder, then MOVED, then FEWER."""
    follow = [{a: b for a, b in zip(row, row[1:] + row[:1])} for row in ([1, 2, 3, 4, 5], MOVED, FEWER)]
    # The slides on air when a list came: each is the last one that the old list's follower does not follow.
    cuts, at = [], 0
    for old in follow[:2]:
        at = next((i for i in range(at, len(slides) - 1) if slides[i + 1][0] != old[slides[i][0]]), None)
        if not check("the recording shows where list %d began" % (len(cuts) + 2), at is not None, [s for s, _ in slides]):
            return
        cuts.append(at)
        at += 1
    one, two = cuts
    check("each list is on air for five slides", min(one, two - one, len(slides) - 1 - two) >= 5, "on air at the changes: slides %d and %d of %d" % (one, two, len(slides)))
    check("the slide on air stays while the new list has it, and goes on from its new place", slides[one + 1][0] == follow[1][slides[one][0]], "%d, then %d" % (slides[one][0], slides[one + 1][0]))
    last, gone = slides[two][0], slides[two][0] not in FEWER
    # The place of a slide that is gone; the list may have become too short for it.
    after = FEWER[min(MOVED.index(last), len(FEWER) - 1)] if gone else follow[2][last]
    check("so it does when the list gets shorter, and a slide that is gone makes room for the one at its place", slides[two + 1][0] == after, "%d, then %d" % (last, slides[two + 1][0]))
    for name, row, part in (("second", follow[1], slides[one + 1:two + 1]), ("third", follow[2], slides[two + 1:])):
        check("the %s list goes on in its own order" % name, all(row[a[0]] == b[0] for a, b in zip(part, part[1:])), [s for s, _ in part])
    # The first and the last are cut by the script. A slide on air at a change waits until its input is handed over: up to five pictures.
    kept = [one] + ([] if gone else [two])
    check("each stays for %d pictures, and through a change of the list for no less" % HOLD,
          all(HOLD <= n <= HOLD + 5 if i in kept else n <= HOLD + 5 if i == two else n == HOLD for i, (_, n) in enumerate(slides) if 0 < i < len(slides) - 1), [n for _, n in slides])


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
    # On air every slide gets another place and another follower, so it does not matter which one the change finds.
    d.must("input", "replace", str(SLIDES), "slides:%s:hold=%d:transition=cut:loop=on" % (",".join("asset://slides/s%d.png" % n for n in MOVED), HOLD))
    time.sleep(HOLD / FPS * 8)
    # Then the list loses two slides.
    d.must("input", "replace", str(SLIDES), "slides:%s:hold=%d:transition=cut:loop=on" % (",".join("asset://slides/s%d.png" % n for n in FEWER), HOLD))
    time.sleep(HOLD / FPS * 8)
    d.p.terminate()
    check("the daemon ends", d.p.wait(30) == 0, d.p.returncode)

    got = read_pictures(whole_film(d.record))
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
            if not check("around %s every picture is whole and in step" % name, len(before) == len(after) == 20 and smooth(before) and smooth(after),
                         "%s … %s, then %s" % (before[-1:], p, after[:1])):
                continue
            check("after %s the movie is where it would have been, within two pictures" % name, abs(after[0][1] - p[1] - n) <= 2, "%d pictures held, %d gone by" % (n, after[0][1] - p[1]))
            if (p, n) == frozen:
                judge_freeze(d.record, got, i, i + n)
    slides = [(p[0] - 20, n) for p, n in rows if p and p[0] > 20]
    note("slides: " + " ".join("%dx%d" % s for s in slides))
    judge_slides(slides)
    begin = next((i for i, p in enumerate(got) if p and p[0] > 20), len(got))
    check("no broken or black picture from the movie to the end of the slides", None not in got[next(i for i, p in enumerate(got) if p):], sum(p is None for p in got[begin:]))


if __name__ == "__main__":
    try:
        main()
    finally:
        for d in show.DAEMONS:
            if d.p.poll() is None:
                d.p.kill()
    print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS inputs_daemon")
    sys.exit(bool(show.FAILED))
