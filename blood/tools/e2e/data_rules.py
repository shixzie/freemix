"""One run of data_rules.sh."""
import json, os, secrets, signal, subprocess, sys, time, types
from program_film import whole_film

import data_daemon

WORK = os.environ["FM_WORK"]
DESK, FILM = WORK + "/desk", WORK + "/program.mp4"
W, H = data_daemon.W, data_daemon.H = 640, 360
MEAN, LOUD = 0.3, 0.002  # A picture is its twin up to this mean difference and this share of pixels that are off by over 40.
FED, ELEMENT = 11, 3  # Element 3 of the lower third is its first line of text, which shows the number.
#   moment: the row of the file, what the title must say, whether the element is on the picture, the twin
MOMENTS = [
    ("there", "Puma,1234.565,2026-12-28T23:30:00Z,yes", ("1.234,57", "29.12.2026 00:30"), True, 111),
    ("gone", "Puma,1234.565,2026-12-28T23:30:00Z,No", ("1.234,57", "29.12.2026 00:30"), False, 112),
    ("back", "Puma,-20000.5,2026-06-30T21:59:00Z,1", ("-20.000,50", "30.06.2026 22:59"), True, 113),
]


def fail(why): raise RuntimeError(why)
def passed(what): print("PASS " + what, flush=True)


p = types.SimpleNamespace(RUN=WORK, fail=fail, passed=passed, daemons=[], said=[], SECRETS={}, keys={r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")})


def put(row):
    with open(DESK + "/.game.csv", "w") as f: f.write("team,points,start,live\n%s\n" % row)
    os.rename(DESK + "/.game.csv", DESK + "/game.csv")


def element(d, number):
    """The element as an agent reads it. The show can change between the two reads."""
    end = time.monotonic() + 10
    while True:
        try: rows = d.agent("designs.elements", {"title": str(number), "offset": 0, "at": d.agent("show.get", {})["revision"]})["rows"]
        except RuntimeError:
            if time.monotonic() > end: raise
            time.sleep(0.2); continue
        return next(r for r in rows if r["element"] == str(ELEMENT))


def hidden(d, by, seconds=20):
    end = time.monotonic() + seconds
    while (seen := element(d, FED)).get("hiddenBy") != by:
        if time.monotonic() > end: d.bad("element %d is hidden by %r, not %r" % (ELEMENT, seen.get("hiddenBy"), by))
        time.sleep(0.2)
    if not seen["visible"]: d.bad("the feed changed the design")


def recorder(d):
    status, raw = d.http("GET", "/api/media/status")
    if status != 200: d.bad("the media status is %d" % status)
    return next(r for r in json.loads(raw)["destinations"] if r["kind"] == "recorder" and r["id"] == 1)


def shot(d):
    """The number of the newest recorded picture, once the change is on it."""
    time.sleep(0.8); at = recorder(d)["accepted"] - 1; time.sleep(0.6)
    return at


def pictures(places):
    chosen = "+".join("eq(n\\,%d)" % n for n in places)
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", whole_film(FILM), "-vf", "select=%s,scale=%d:%d" % (chosen, W, H), "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"], capture_output=True, check=True).stdout
    if len(set(places)) != len(places) or len(raw) != len(places) * W * H: fail("the recording has %d of the %d pictures asked for" % (len(raw) // (W * H), len(places)))
    return [raw[i * W * H:(i + 1) * W * H] for i in range(len(places))]


def judge(places):
    shots = pictures(places)
    fed, twins = shots[0::2], shots[1::2]
    lit = [i for one in twins for i in range(W * H) if one[i] > 60]
    if len(lit) < 600: fail("Program is empty where the twins should be")
    box = min(i % W for i in lit), min(i // W for i in lit), max(i % W for i in lit) + 1, max(i // W for i in lit) + 1
    worst, nearest = 0.0, 255.0
    for i, (name, *_) in enumerate(MOMENTS):
        mean, loud = data_daemon.differ(fed[i], twins[i], box); worst = max(worst, mean)
        if mean > MEAN or loud > LOUD: fail("`%s` is not its twin: mean %.2f, %.2f%% loud, in %r" % (name, mean, 100 * loud, box))
        nearest = min([nearest] + [data_daemon.differ(fed[i], twins[k], box)[0] for k in range(len(MOMENTS)) if k != i])
    # A wrong moment within the limit would pass as the right one, so there is no verdict then.
    if nearest <= max(MEAN, 2 * worst): fail("the judge cannot tell the moments apart: another one differs by only %.2f, the limit is %.2f and the right ones differ by up to %.2f" % (nearest, MEAN, worst))
    passed("on Program: there, gone and back look like the titles made by hand (mean difference at most %.2f of 255; any other moment differs by at least %.2f)" % (worst, nearest))


def lost(d, row, words, by):
    """A design edit takes the element away. The words follow the row without it, and undo brings it back as this newest row says."""
    d.agent("designs.removeElement", {"title": str(FED), "element": str(ELEMENT)}, "edit")
    step = d.agent("show.get", {})["nextUndo"]
    put(row); d.shows(FED, words)
    want = "current", [{"field": "0", "status": "missing", "element": str(ELEMENT)}]
    end, seen = time.monotonic() + 10, None
    while seen != want:
        if time.monotonic() > end: d.bad("the mapping says %r, not %r" % (seen, want))
        time.sleep(0.2)
        # Only this method logs in as an editor, who gets the detail.
        found = next(m for m in d.agent("data.mappings", {})["mappings"] if m["mapping"] == "lower")
        seen = found["state"], (found["detail"] or {}).get("problems")
    d.agent("history.undo", {"edit": step}, "history")
    hidden(d, by, 2)


def show():
    bundle = WORK + "/show.freemix"
    data_daemon.new_show(bundle)
    with open(bundle + "/project.json") as f: whole = json.load(f)
    whole["project"]["settings"]["video"]["dims"] = {"width": W, "height": H}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)
    d = data_daemon.Daemon(p, bundle, wait=90)
    for number in (FED, *[m[4] for m in MOMENTS]):
        d.agent("designs.create", {"title": str(number), "name": "Title %d" % number, "preset": "lower_third", "width": 1920, "height": 1080}, "edit")
    for _, _, words, there, twin in MOMENTS:
        d.type(twin, words)
        if not there and os.environ.get("RULES_BREAK") != "twin": d.agent("designs.putElement", {"title": str(twin), "definition": dict(element(d, twin), visible=False)}, "edit")
    d.stop()

    os.makedirs(DESK); put(MOMENTS[0][1])
    feeds = WORK + "/feeds.json"
    with open(feeds, "w") as f:
        json.dump({"version": 1, "sources": [{"id": "game", "file": {"root": DESK, "path": "game.csv"}, "format": "csv", "interval_ms": 300, "stale_ms": 5000}],
                   "titles": [{"id": "lower", "source": "game", "input": FED, "row": 0, "elements": [{"element": ELEMENT, "column": "live", "off_word": "no"}], "fields": [
                       {"field": 1, "column": "points", "kind": "text", "fallback": "TBC", "rule": {"format": {"decimals": 2, "thousands": ".", "point": ","}}},
                       {"field": 2, "column": "start", "kind": "text", "fallback": "TBC", "rule": {"date": {"pattern": "%d.%m.%Y %H:%M", "utc_offset": "+01:00"}}}]}]}, f)
    os.chmod(feeds, 0o600)
    d = data_daemon.Daemon(p, bundle, "--record-program", FILM, "--record-on-start", feeds=feeds, wait=90)
    end = time.monotonic() + 20
    while not recorder(d)["accepted"]:
        if time.monotonic() > end: d.bad("nothing is recorded")
        time.sleep(0.1)
    places = []
    for name, row, words, there, twin in MOMENTS:
        put(row); d.cut(FED); d.shows(FED, words); hidden(d, None if there else "lower"); places.append(shot(d))
        if name == "gone":
            look = d.feed("feed", "preview", "lower")
            if "element %d" % ELEMENT not in look or " hide now hidden" not in look: d.bad("the preview says %r" % look)
        d.cut(twin); places.append(shot(d))
    passed("a row writes %s and %s, and takes an element off the title and puts it back; the design stays as it is" % MOMENTS[0][2])
    put(MOMENTS[1][1]); d.shows(FED, MOMENTS[1][2]); hidden(d, "lower")
    # Hidden when it was cut and shown by the newest row, then the other way round. No row comes after that, so the restart
    # below opens the project that the last undo left.
    lost(d, "Puma,7,2026-12-28T23:30:00Z,yes", ("7,00", "29.12.2026 00:30"), None)
    lost(d, MOMENTS[1][1], MOMENTS[1][2], "lower")
    passed("a row is written without an element that the title has lost, the mapping names it, and undo brings it back as the newest row says")
    d.stop(); judge(places)

    # ---- who shows it again
    os.remove(DESK + "/game.csv")
    d = data_daemon.Daemon(p, bundle, feeds=feeds, wait=90)
    time.sleep(3); hidden(d, "lower", 1)
    if d.words(FED) != MOMENTS[1][2]: d.bad("the title changed without its file: %r" % (d.words(FED),))
    d.stop()
    passed("restart: the project that an undo left opens, and the element stays hidden while the source has nothing to say")
    d = data_daemon.Daemon(p, bundle, wait=90)
    hidden(d, None)
    if d.words(FED) != MOMENTS[1][2]: d.bad("the title lost its words: %r" % (d.words(FED),))
    d.stop()
    passed("without the data feed file the daemon shows the element again and the title keeps its words")


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try: show()
    except RuntimeError as why:
        print("FAIL %s" % why, flush=True); sys.exit(1)
    finally:
        for d in p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


if __name__ == "__main__": main()
