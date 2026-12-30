"""One show with a drawing: routed to the first recorded output and kept off the second."""
import copy, glob, json, os, subprocess, time
from web_cdp import WORK, check, story, wait
from web_daemon import Daemon

GRID, BOARD, CHANNEL = 65535, 1, 4
RED, BLUE = (255, 32, 32), (0, 200, 255)
PEN, BOX = [(0.10 + 0.03 * n, 0.20) for n in range(11)], [(0.60, 0.60), (0.80, 0.80)]
ON_PEN, ON_BOX, CLEAR = (0.25, 0.20), (0.70, 0.60), (0.50, 0.92)


def near(pixel, color, slack=60):
    return all(abs(a - b) <= slack for a, b in zip(pixel, color))


def last_picture(path):
    """Size and pixels of a picture one second before the end, and the length in frames."""
    ask = ["ffprobe", "-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=width,height,nb_read_packets", "-of", "json", path]
    s = json.loads(subprocess.run(ask, capture_output=True, text=True, check=True).stdout)["streams"][0]
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-sseof", "-1", "-i", path, "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True, check=True).stdout
    w, h = s["width"], s["height"]
    return (lambda x, y: tuple(raw[(int(y * h) * w + int(x * w)) * 3:][:3])), int(s["nb_read_packets"])


def run(browser, held):
    d = Daemon(media=["--sim"])
    held.append(lambda: d.stop())
    d.stop()
    with open(d.bundle + "/project.json") as f:
        project = json.load(f)
    body = project if "outputs" in project else project["project"]
    if not any(o["id"]["value"] == 2 for o in body["outputs"]):
        body["outputs"].append(dict(copy.deepcopy(body["outputs"][0]), id={"value": 2}, name="Venue"))
        with open(d.bundle + "/project.json", "w") as f:
            json.dump(project, f)
    files = [WORK + "/stream.mp4", WORK + "/venue.mp4"]
    d.media = ["--native-media", "--telestrator", str(BOARD), "--record-program", files[0], "--record-program-2", files[1], "--record-output-2", "2", "--record-on-start"]
    d.start()

    desk = d.agent("telestrator.list", {})
    board = next(b for b in desk["boards"] if b["input"] == str(BOARD))
    me = {"input": str(BOARD), "run": desk["run"]}
    names = [o["output"] for o in d.agent("outputs.routes", {})["outputs"]]
    check("the agent finds the board and both outputs", board["state"] == "live" and names[:2] == ["1", "2"], "%s, outputs %s" % (board["state"], names))
    # Green, so that no ink looks like the show.
    d.ask("cut 3")
    for slot in (1, 2):
        d.agent("outputs.setRoute", {"slot": slot, "output": str(slot), "source": "program", "overlays": "routed", "audio": "master"}, "edit,switch")
        d.agent("telestrator.setRoute", {"channel": CHANNEL, "output": str(slot), "included": slot == 1}, "edit,switch")
    routes = d.agent("outputs.routes", {})["routes"]
    check("both outputs follow masks of their own", [r["overlays"] for r in routes] == ["routed", "routed"], routes)
    d.agent("telestrator.onAir", dict(input=str(BOARD), channel=CHANNEL, on=True), "switch")

    page = browser.page(browser.context(), 1180, 1000, False)
    d.enter(page, d.url + "/operator", "graphics")
    page.open(d.url + "/draw?lang=en")
    wait("the page may draw", 10, lambda: (page.safe("document.getElementById('status').textContent") or "").startswith("Ready"))

    def canvas(name, fx, fy):
        return tuple(page.run("(()=>{const c=document.getElementById(%r),o=document.createElement('canvas');o.width=o.height=1;const g=o.getContext('2d');"
                              "g.drawImage(c,-Math.round(%r*(c.width-1)),-Math.round(%r*(c.height-1)));return [...g.getImageData(0,0,1,1).data]})()" % (name, fx, fy)))

    def pen(points):
        page.run("document.getElementById('stage').scrollIntoView({block:'center'})")
        x, y, w, h = page.run("(()=>{const r=document.getElementById('board').getBoundingClientRect();return [r.left,r.top,r.width,r.height]})()")
        steps = [("mousePressed", points[0])] + [("mouseMoved", p) for p in points[1:]] + [("mouseReleased", points[-1])]
        for kind, (fx, fy) in steps:
            page.call("Input.dispatchMouseEvent", {"type": kind, "x": x + fx * w, "y": y + fy * h, "button": "left", "buttons": 0 if kind == "mouseReleased" else 1,
                                                   "clickCount": 1, "force": 0.7, "pointerType": "pen"})
            time.sleep(0.02)

    marks = lambda: sorted(p["marks"] for p in next(b for b in d.agent("telestrator.people", {})["boards"] if b["input"] == str(BOARD))["people"])
    pen(PEN)
    wait("the daemon has the stroke", 3, lambda: marks() == [1], 0.1)
    corners = [round(v * GRID) for p in BOX for v in p]
    d.agent("telestrator.draw", dict(me, tool="rectangle", color=0x00C8FF, width=12, points=corners), "media")
    wait("the page shows the agent's box", 3, lambda: near(canvas("board", *ON_BOX), BLUE))
    check("both marks are on the board and the page", marks() == [1, 1] and near(canvas("board", *ON_PEN), RED), str(marks()))
    d.agent("telestrator.undo", me, "media")
    wait("the agent's undo reaches the page", 3, lambda: canvas("board", *ON_BOX)[3] == 0)
    check("it took the agent's own mark, not the person's", near(canvas("board", *ON_PEN), RED) and sum(marks()) == 1, str(marks()))
    d.agent("telestrator.redo", me, "media")
    wait("and redo brings it back", 3, lambda: near(canvas("board", *ON_BOX), BLUE))
    page.press("#undo")
    wait("the person's undo takes the stroke", 3, lambda: canvas("board", *ON_PEN)[3] == 0)
    check("and not the agent's box", near(canvas("board", *ON_BOX), BLUE))
    page.press("#redo")
    wait("both marks are back", 3, lambda: near(canvas("board", *ON_PEN), RED) and sum(marks()) == 2, 0.1)

    # The picture underneath: an input that is on no bus.
    under = lambda fx, fy: canvas("under", fx, fy)
    choose = lambda v: page.run("(()=>{const s=document.getElementById('inputs');s.value=%r;s.dispatchEvent(new Event('change'));return s.value})()" % v)
    rows = d.api("GET", "/api/inputs", role="viewer")[1]["inputs"]
    wait("the page lists the inputs", 5, lambda: page.run("document.getElementById('inputs').options.length") == len(rows) + 1)
    listed = page.run("[...document.getElementById('inputs').options].slice(1).map(o=>o.textContent)")
    check("with the names of the show", listed == ["%d \u00b7 %s" % (r["id"], r["name"]) for r in rows], str(listed))
    page.press("[data-see='program']")
    wait("Program is below the marks", 5, lambda: page.run("!document.getElementById('under').hidden") and under(*CLEAR)[3] == 255)
    before = [under(x / 10, 0.92) for x in range(1, 10)]
    d.ask("preview 4")
    check("the page takes the choice of input 2", choose("2") == "2" and page.run("[...document.querySelectorAll('[data-see]')].every(b=>b.getAttribute('aria-pressed')==='false')"))
    wait("input 2 is below the marks, while Program shows 3 and Preview 4", 5, lambda: [under(x / 10, 0.92) for x in range(1, 10)] != before)
    second = under(*CLEAR)
    state = d.status()
    check("choosing it changed no bus", state["realized_program"] == 3 and state["realized_preview"] == 4, "it looks like %s" % (second,))
    wait("the marks stay on top", 1, lambda: near(canvas("board", *ON_PEN), RED))
    check("no choice removes the picture", choose("") == "" and page.run("document.getElementById('under').hidden"))
    # The status of a refused request: another input than the show's, and no session.
    ask = "fetch('/draw/view?of=%s',{headers:{'X-FreeMix-Draw':document.getElementById('desk').dataset.key}}).then(r=>r.status)"
    check("an input that is not there is refused", page.run(ask % "999") == 404 and page.run(ask % "x") == 400)
    check("no script errors or policy violations", not [m for m in page.logs if m[0] != "network"], str(page.logs[:4]))

    time.sleep(3)
    d.stop()
    found = [sorted(glob.glob(f[:-4] + "*.mp4")) for f in files]
    check("both outputs were recorded", [len(f) for f in found] == [1, 1], str([os.path.basename(p) for f in found for p in f]))
    (one, n1), (two, n2) = last_picture(found[0][0]), last_picture(found[1][0])
    check("the drawing is in the output it is routed to", near(one(*ON_PEN), RED) and near(one(*ON_BOX), BLUE), "%s %s" % (one(*ON_PEN), one(*ON_BOX)))
    check("the other output shows the show without it", not near(two(*ON_PEN), RED) and not near(two(*ON_BOX), BLUE) and near(two(*CLEAR), one(*CLEAR), 12),
          "%s %s, elsewhere %s and %s" % (two(*ON_PEN), two(*ON_BOX), one(*CLEAR), two(*CLEAR)))
    check("both files are of one length", abs(n1 - n2) <= 5 and n1 > 100, "%d and %d frames" % (n1, n2))
    return "%d frames in each file" % n1


story(run)
