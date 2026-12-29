"""One run of data_formats.sh. A title that a file fills must look on Program as its twin that was typed by hand."""
import json, os, secrets, signal, subprocess, sys, time, types
from program_film import whole_film

import data_daemon

WORK = os.environ["FM_WORK"]
DESK, FILM = WORK + "/desk", WORK + "/program.mp4"
W, H = data_daemon.W, data_daemon.H = 640, 360
INTERVAL_MS, STALE_MS = 300, 2000
CHANGED, REPAIRED, TWIN = 1000, 3000, 100  # Added to a title's number: moments of the same title, and its twins.


def rss(title, summary):
    return ('<?xml version="1.0"?><rss version="2.0"><channel><title>Desk</title><link>https://example.test/</link><item><title>%s</title><link>https://example.test/1</link>'
            '<description><![CDATA[%s]]></description><guid>1</guid></item><item><title>Older</title><description>Not this one</description></item></channel></rss>' % (title.replace("&", "&amp;"), summary))


def atom(title, summary):
    return ('<?xml version="1.0"?><feed xmlns="http://www.w3.org/2005/Atom"><title>Desk</title><entry><title>%s</title><link href="https://example.test/2"/><id>2</id>'
            '<updated>2026-12-28T12:00:00Z</updated><summary>%s</summary></entry></feed>' % (title, summary))


def table(team, points):
    return "<html><body><h1>League</h1><table class=t><tr><th>Team</th><th>Points</th></tr>\n<tr><td><b>%s</b></td><td>%s</td></tr>\n<tr><td>Other</td><td>0</td></tr></table></body></html>" % (team.replace("&", "&amp;"), points)


def tsv(team, points): return "Team\tPoints\n%s\t%s\nOther\t0\n" % (team, points)
def text(line): return "\n  %s  \n" % line


#    input: source, file, format, columns, how a row becomes a file, three rows, the damaged file, the word for the damage
CASES = {
    11: ("rss", "news.xml", "feed", ("title", "summary"), rss, [("Águilas & Owls", "Kick-off at nine"), ("Rain delays", "Second half late"), ("Match resumes", "Crowd returns")],
         rss("Half a file", "never")[:260], "parse"),
    12: ("atom", "atom.xml", "feed", ("title", "summary"), atom, [("Harbour open", "Ferries sail"), ("Harbour shut", "Storm warning"), ("Harbour calm", "Ferries again")],
         "<html><body>502 Bad Gateway</body></html>", "parse"),
    13: ("html", "table.html", "html", ("Team", "Points"), table, [("Lynx & Co", "41"), ("Lynx & Co", "44"), ("Pumas", "45")],
         table("Never", "9").split("Never")[0], "parse"),
    14: ("tsv", "scores.tsv", "tsv", ("Team", "Points"), tsv, [("Zürich, East", "7"), ("Zürich, East", "10"), ("Basel", "11")],
         "Team\tPoints\nNever\n", "parse"),
    15: ("text", "line.txt", "text", ("text",), text, [("Bridge closed",), ("Bridge open again",), ("Tunnel closed",)],
         b"Never \xff\xfe\xfa", "encoding"),
}


def fail(why): raise RuntimeError(why)
def passed(what): print("PASS " + what, flush=True)


p = types.SimpleNamespace(RUN=WORK, fail=fail, passed=passed, daemons=[], said=[], SECRETS={}, keys={r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")})


def put(name, body):
    """As an editor saves a file: whole, under its name at once."""
    with open("%s/.%s" % (DESK, name), "wb") as f: f.write(body if isinstance(body, bytes) else body.encode())
    os.rename("%s/.%s" % (DESK, name), "%s/%s" % (DESK, name))


def shows(d, number, row, seconds=30):
    """The title's own words, read through freemix-cli. Text has one column, so the title's second field is not its business."""
    end = time.monotonic() + seconds
    while (seen := d.words(number)[:len(row)]) != row:
        if time.monotonic() > end: d.bad("title %d shows %r, not %r; feeds: %s" % (number, seen, row, d.feed("feeds", "--details")[-1500:]))
        time.sleep(0.1)


def source(d, name): return next(s for s in d.agent("data.sources", {})["sources"] if s["source"] == name)


def until(d, name, what, test, seconds=20):
    end = time.monotonic() + seconds
    while not test(row := source(d, name)):
        if time.monotonic() > end: d.bad("source %s never was %s: %r" % (name, what, row))
        time.sleep(0.1)
    return row


class Film:
    """Which picture of the recording belongs to a moment: the recorder's own count, which has the pictures it had to repeat."""

    def __init__(self, d):
        self.d, self.shots = d, {}
        end = time.monotonic() + 20
        while not (row := self.recorder())["accepted"]:
            if time.monotonic() > end: d.bad("nothing is recorded")
            time.sleep(0.1)

    def recorder(self):
        status, raw = self.d.http("GET", "/api/media/status")
        if status != 200: self.d.bad("the media status is %d" % status)
        return next(r for r in json.loads(raw)["destinations"] if r["kind"] == "recorder" and r["id"] == 1)

    def shot(self, key):
        time.sleep(0.7); self.shots[key] = self.recorder()["accepted"] - 1; time.sleep(0.5)

    def pictures(self):
        places = sorted(set(self.shots.values()))
        chosen = "+".join("eq(n\\,%d)" % n for n in places)
        raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", whole_film(FILM), "-vf", "select=%s,scale=%d:%d" % (chosen, W, H), "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"], capture_output=True, check=True).stdout
        if len(raw) != len(places) * W * H: fail("the recording has %d of the %d pictures asked for" % (len(raw) // (W * H), len(places)))
        at = {n: raw[i * W * H:(i + 1) * W * H] for i, n in enumerate(places)}
        return {key: at[n] for key, n in self.shots.items()}


def ink(a):
    """The box of the title's bar and words. Everything else of a title input is black."""
    lit = [i for i in range(W * H) if a[i] > 60]
    if len(lit) < 200: return None
    xs, ys = [i % W for i in lit], [i // W for i in lit]
    return min(xs), min(ys), max(xs) + 1, max(ys) + 1


# What one title may differ from the same words typed by hand: of 255, and the share of pixels off by over 40.
MEAN, LOUD = 0.3, 0.002


def judge(shots, pairs):
    worst, nearest = (0.0, 0.0), 255.0
    for fed, typed in pairs:
        box = ink(shots[typed])
        if box is None: fail("Program is empty where twin %d should be" % typed)
        mean, loud = data_daemon.differ(shots[fed], shots[typed], box); worst = max(worst[0], mean), max(worst[1], loud)
        if mean > MEAN or loud > LOUD: fail("moment %d of title %d is not its twin %d: mean %.2f, %.2f%% loud, in %r" % (fed, fed % 1000, typed, mean, 100 * loud, box))
        for other in {o for _, o in pairs if o != typed}:
            far, wild = data_daemon.differ(shots[fed], shots[other], box); nearest = min(nearest, far)
            if far <= MEAN and wild <= LOUD: fail("the judge cannot tell twin %d from twin %d: mean %.2f, %.2f%% loud" % (other, typed, far, 100 * wild))
    passed("on Program: %d moments of %d titles filled by files match the ones typed by hand (mean difference at most %.2f of 255, %.2f%% of pixels off by over 40; any other title differs by at least %.2f)"
           % (len(pairs), len(CASES), worst[0], 100 * worst[1], nearest))


def show():
    bundle = WORK + "/show.freemix"
    data_daemon.new_show(bundle)
    with open(bundle + "/project.json") as f: whole = json.load(f)
    whole["project"]["settings"]["video"]["dims"] = {"width": W, "height": H}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)
    typed = {number + TWIN * (i + 1): row for number, case in CASES.items() for i, row in enumerate(case[5])}
    if os.environ.get("FORMATS_BREAK") == "twin": typed[13 + 2 * TWIN] = ("Lynx & Co", "43")
    d = data_daemon.Daemon(p, bundle, wait=90)
    for number in [*CASES, *typed]:
        d.agent("designs.create", {"title": str(number), "name": "Title %d" % number, "preset": "lower_third", "width": 1920, "height": 1080}, "edit")
    for number, row in typed.items(): d.type(number, row)
    d.stop()

    os.makedirs(DESK)
    for name, path, _, _, make, rows, _, _ in CASES.values(): put(path, make(*rows[0]))
    feeds = WORK + "/feeds.json"
    with open(feeds, "w") as f:
        json.dump({"version": 1, "sources": [{"id": c[0], "file": {"root": DESK, "path": c[1]}, "format": c[2], "interval_ms": INTERVAL_MS, "stale_ms": STALE_MS} for c in CASES.values()],
                   "titles": [{"id": "m-" + c[0], "source": c[0], "input": n, "row": 0, "fields": [{"field": i + 1, "column": x, "kind": "text"} for i, x in enumerate(c[3])]} for n, c in CASES.items()]}, f)
    os.chmod(feeds, 0o600)
    d = data_daemon.Daemon(p, bundle, "--record-program", FILM, "--record-on-start", feeds=feeds, wait=90)
    film, pairs = Film(d), []
    for number, case in CASES.items(): shows(d, number, case[5][0])
    passed("RSS, Atom, an HTML table, TSV and text files fill their titles")

    for number, (name, path, _, _, make, rows, damaged, word) in CASES.items():
        d.cut(number); film.shot(number)
        put(path, make(*rows[1])); shows(d, number, rows[1]); film.shot(number + CHANGED)
        put(path, damaged)
        until(d, name, "refused", lambda s: s["detail"]["fault"])
        # Longer than the data may be old, and more than one try.
        row = until(d, name, "stale with a second failed read", lambda s: s["status"] == "stale" and int(s["detail"]["failures"]) >= 2)
        if row["detail"]["fault"] != word or not row["detail"].get("hint"): d.bad("%s: the damage is called %r, not %s with a hint" % (name, row, word))
        if d.words(number)[:len(rows[1])] != rows[1]: d.bad("%s: the damaged file changed the title to %r" % (name, d.words(number)))
        film.shot(number + 2 * CHANGED)
        put(path, make(*rows[2])); shows(d, number, rows[2])
        until(d, name, "fresh again", lambda s: s["status"] == "fresh" and not s["detail"]["fault"]); film.shot(number + REPAIRED)
        if d.program() != number: d.bad("title %d left Program" % number)
        for i in range(3): d.cut(number + TWIN * (i + 1)); film.shot(number + TWIN * (i + 1))
        pairs += [(number, number + TWIN), (number + CHANGED, number + 2 * TWIN), (number + 2 * CHANGED, number + 2 * TWIN), (number + REPAIRED, number + 3 * TWIN)]
        passed("%s on Program: follows a change; a damaged file is `%s` with a hint after %s failed reads, and the title keeps its last good row; the whole file brings the next row" % (name, word, row["detail"]["failures"]))

    for case in CASES.values(): os.remove(DESK + "/" + case[1])
    for number, case in CASES.items():
        until(d, case[0], "missing", lambda s: s["detail"]["fault"] == "not_found")
        if d.words(number)[:len(case[5][2])] != case[5][2]: d.bad("%s: the missing file changed the title to %r" % (case[0], d.words(number)))
    passed("all five files deleted: each source says `not_found` and each title keeps its words (read through freemix-cli)")
    row = film.recorder(); print("info the recorder took %d pictures, dropped %s, repeated %s" % (row["accepted"], row.get("dropped"), row.get("repeated")), flush=True)
    d.stop(); judge(film.pictures(), pairs)


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try: show()
    except RuntimeError as why:
        print("FAIL %s" % why, flush=True); sys.exit(1)
    finally:
        for d in p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


if __name__ == "__main__": main()
