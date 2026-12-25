"""One run of presentation_input.sh. Every page is judged against LibreOffice's own PNG export of its slide."""
import glob, http.server, io, json, os, secrets, shutil, socket, subprocess, sys, tempfile, threading, time, types
import hostile_wire

import numpy
from PIL import Image

import data_daemon
import presentation_decks as decks

RUN, BIN = os.environ["RUN"], os.environ["FM_BIN"]
data_daemon.W, data_daemon.H = 960, 540


def fail(why): print("FAIL " + why); raise SystemExit(1)
def passed(what): print("PASS " + what, flush=True)


# data_daemon.Daemon wants the test it belongs to
p = types.SimpleNamespace(RUN=RUN, fail=fail, passed=passed, daemons=[], said=[], SECRETS={}, keys={r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")})
os.makedirs(RUN + "/tmp"); TMP = {"TMPDIR": RUN + "/tmp"}  # where converters work


class Web(http.server.BaseHTTPRequestHandler):
    hits = 0
    def do_GET(self): Web.hits += 1; self.send_response(404); self.end_headers()
    do_HEAD = do_OPTIONS = do_PROPFIND = do_GET
    def log_message(self, *_): pass


web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Web)
threading.Thread(target=web.serve_forever, daemon=True).start()


def gray(path, width=960, height=540):
    return numpy.asarray(Image.open(path).convert("RGB").resize((width, height), Image.BOX), dtype=numpy.int16)


def differ(a, b):
    """(mean difference of 255, share of pixels off by more than 48) after halving both, so that edges a fraction of a pixel apart count little"""
    d = numpy.abs(a - b); return float(d.mean()), float((d.max(axis=2) > 48).mean())


def saved(bundle, number):
    """The pictures of a slideshow input as the project names them."""
    show = json.load(open(bundle + "/project.json")); found = []

    def seek(node, owner=None):
        if isinstance(node, dict):
            at = node.get("id", owner); at = at.get("value") if isinstance(at, dict) else at
            if "asset_uri" in node and at == number: found.append(bundle + "/assets/" + node["asset_uri"][len("asset://"):])
            for v in node.values(): seek(v, at)
        elif isinstance(node, list):
            for v in node: seek(v, owner)
    seek(show); return found


def judge(what, pages, refs):
    if len(pages) != len(refs): fail("%s: %d pages for %d slides" % (what, len(pages), len(refs)))
    got, want = [gray(x) for x in pages], [gray(x) for x in refs]; worst, nearest = (0.0, 0.0), 255.0
    for i, a in enumerate(got):
        mean, loud = differ(a, want[i]); worst = max(worst[0], mean), max(worst[1], loud)
        if mean > 2.5 or loud > 0.02:
            shutil.copy(pages[i], RUN + "/../bad-page.png"); shutil.copy(refs[i], RUN + "/../bad-ref.png")
            fail("%s: page %d is off by %.2f of 255 on average, %.2f%% of pixels by over 48" % (what, i + 1, mean, 100 * loud))
        nearest = min([nearest] + [differ(a, b)[0] for k, b in enumerate(want) if k != i])
    if nearest < 2 * max(worst[0], 1): fail("%s: the judge cannot tell slides apart (%.2f)" % (what, nearest))
    passed("%s: %d pages match LibreOffice's PNG export (worst mean difference %.2f of 255, at most %.2f%% of pixels off by over 48; any other slide differs by at least %.1f)" % (what, len(pages), worst[0], 100 * worst[1], nearest))


def left_behind(when):
    end = time.monotonic() + 3
    while time.monotonic() < end:
        rows = [r for r in subprocess.run(["ps", "-eo", "pid,args"], capture_output=True, text=True).stdout.splitlines() if "freemix-deck-" in r]
        files = os.listdir(RUN + "/tmp")
        if not rows and not files: return
        time.sleep(0.1)
    fail("%s left %r and %r" % (when, rows, files))


def refused(name, path, wanted, limit, extra=()):
    """The daemon must not start, must say why without the path, and must leave the project and the machine clean."""
    bundle = "%s/refused-%s.freemix" % (RUN, name); began = time.monotonic()
    env = {k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}; env.update({"FREEMIX_%s_TOKEN" % r.upper(): k for r, k in p.keys.items() if r != "admin"}); env.update(TMP, HOME=RUN + "/home"); env.update(extra)
    port = data_daemon.free_ports(1)[0]
    try: r = subprocess.run([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(port), "--presentation", "40=" + path], capture_output=True, text=True, env=env, timeout=limit)
    except subprocess.TimeoutExpired: fail("%s: no answer in %d s" % (name, limit))
    said = [l for l in r.stderr.splitlines() if "presentation: " in l]
    if r.returncode != 1 or not said or wanted not in said[0]: fail("%s: exit %d, %s" % (name, r.returncode, r.stderr[-600:]))
    if path in r.stderr or RUN in said[0]: fail("%s: the message shows a path: %s" % (name, said[0]))
    if glob.glob(bundle + "/assets/decks/*"): fail("%s left pages in the project" % name)
    left_behind(name); return said[0].split("presentation: ", 1)[1], time.monotonic() - began


def page(d, number, *more): return json.loads(d.feed("page", str(number), "show", *more, "--json", key="operator"))


def small(d, number, at, key="operator"):
    """The picture of one page as Studio's Presenter page asks for it, over the control port itself. None if there is none."""
    say = lambda kind, body: json.dumps({"Client": {"0": {kind: {"0": body}}}}).encode() + b"\n"
    def find(node, name):
        if isinstance(node, dict):
            if name in node: return node[name]
            node = list(node.values())
        for one in node if isinstance(node, list) else ():
            if (got := find(one, name)) is not None: return got
    with socket.create_connection(("127.0.0.1", d.control), timeout=10) as link, link.makefile("rb") as lines:
        link.sendall(b"Bearer " + p.keys[key].encode() + b"\n" + say("Handshake", {"protocol": hostile_wire.version(), "build": "x", "client_type": "Studio", "desired_role": key.capitalize(), "resume_cursor": None}))
        asked = False
        while line := lines.readline():
            if not asked and b'"Snapshot"' in line[:200]:
                asked = True; link.sendall(say("PagedPageRequest", {"request_id": "small", "input": number, "page": at, "thumbnail": True}))
            elif asked and b'"small"' in line:
                if len(line) > 65536: d.bad("a page's picture is a line of %d bytes" % len(line))
                got = find(json.loads(line), "Thumbnail")
                if not got: return None
                picture = Image.open(io.BytesIO(bytes(got["data"]))); picture.load()
                if picture.size != (got["width"], got["height"]) or picture.format != "QOI": d.bad("the picture is %s %s" % (picture.format, picture.size))
                return numpy.asarray(picture.convert("RGB"), dtype=numpy.int16)
    d.bad("no answer about the picture of page %d" % at)


def small_pages(d, wanted):
    """On air and next, as a presenter sees them, must each be nearest to the right slide."""
    end = time.monotonic() + 5; refs = {}
    for at, right in wanted:
        while (got := small(d, 40, at)) is None:
            if time.monotonic() > end: d.bad("page %d has no picture" % (at + 1))
            time.sleep(0.2)
        far = [float(numpy.abs(got - gray(x, got.shape[1], got.shape[0])).mean()) for x in right[1]]
        if far.index(min(far)) != right[0] or min(far) > 6: d.bad("the small picture of page %d is off: %r" % (at + 1, far))
        refs[at + 1] = round(min(far), 2)
    return refs


def show():
    began = time.monotonic(); office = decks.Office(RUN + "/office")
    try:
        made = {40: RUN + "/talk.pptx", 41: RUN + "/talk.odp", 42: RUN + "/office.pptx", 43: RUN + "/office.pdf"}
        decks.make_pptx(made[40], 1); office.save(made[40], made[41], "impress8"); office.save(made[41], made[42], "Impress MS PowerPoint 2007 XML"); office.save(made[41], made[43], "impress_pdf_Export")
        refs = {n: office.export(made[n], "%s/ref-%d" % (RUN, n)) for n in (40, 41, 42)}
        shown = [0, 1, 2, 3, 5]  # the fifth slide is hidden
        refs = {n: [r[i] for i in shown] for n, r in refs.items()}; refs[43] = refs[41]
        decks.make_pptx(RUN + "/new.pptx", 5, body="Changed text"); fresh = office.export(RUN + "/new.pptx", RUN + "/ref-new"); fresh = [fresh[i] for i in shown]
        office.macro_deck(RUN + "/macro.odp", RUN + "/pwned")
        if not office.runs_macro(RUN + "/macro.odp", RUN + "/pwned"): fail("the macro deck runs no macro even where that is allowed, so it proves nothing")
    finally: office.close()

    # ---- four kinds of files, each with poppler and with MuPDF
    first = None
    for tool, other in (("poppler", "FREEMIX_MUTOOL"), ("MuPDF", "FREEMIX_PDFTOPPM")):
        bundle = "%s/%s.freemix" % (RUN, tool); began = time.monotonic()
        args = [w for n, f in made.items() for w in ("--presentation", "%d=%s" % (n, f))]
        d = data_daemon.Daemon(p, bundle, *args, extra=dict(TMP, **{other: "/nowhere"}), wait=200); took = time.monotonic() - began
        log = open(d.log).read(); d.stop()
        if log.count("pages were drawn by the installed converters") != 4: d.bad("not every deck was drawn")
        if "no network wall" in log: d.bad("the converters had no network wall")
        left_behind(tool)
        for n, kind in ((40, "PPTX of python-pptx"), (41, "ODP of LibreOffice"), (42, "PPTX of LibreOffice"), (43, "PDF of LibreOffice")): judge("%s, %s" % (kind, tool), saved(bundle, n), refs[n])
        passed("%s: four decks were drawn in %.0f s behind the network wall, and nothing stays in the temporary folder" % (tool, took))
        first = first or bundle

    # ---- on air: notes, turning, a changed file
    deck = RUN + "/air.pptx"; shutil.copy(made[40], deck); bundle = RUN + "/air.freemix"; film = RUN + "/air.mp4"; data_daemon.new_show(bundle)
    d = data_daemon.Daemon(p, bundle, "--presentation", "40=" + deck, "--record-program", film, "--record-on-start", extra=TMP, wait=90)
    marks = []
    d.cut(1); time.sleep(1); marks.append((d.cut(40), refs[40][0], "page 1")); time.sleep(1.2)
    for k, i in enumerate(shown):
        if k: d.feed("page", "40", "next", key="operator")
        end = time.monotonic() + 5
        while (now := page(d, 40))["on_air"] != k + 1:
            if time.monotonic() > end: d.bad("page %d never came: %r" % (k + 1, now))
        if (now["title"], now["notes"], now["pages"]) != (decks.SLIDES[i][0], decks.SLIDES[i][1], 5): d.bad("page %d reads %r" % (k + 1, now))
        if k: marks.append((time.monotonic(), refs[40][k], "page %d" % (k + 1))); time.sleep(1.2)
    if page(d, 40, "2")["title"] != decks.SLIDES[1][0] or page(d, 40, "2")["on_air"] != 5: d.bad("reading page 2 while page 5 is on air")
    if d.cli("remote", "127.0.0.1:%d" % d.control, "page", "40", "show", key="viewer", ok=False).strip(): d.bad("a viewer reads the notes")
    got = d.agent("pages.get", {"input": "40", "page": 3})
    if (got.get("title"), got.get("next")) != (decks.SLIDES[2][0], decks.SLIDES[3][0]): d.bad("the agent reads %r" % got)
    passed("notes: titles and presenter notes, Arabic ones too, follow the page on air in the CLI and for an agent, and a viewer gets none")
    d.feed("page", "40", "2", key="operator"); time.sleep(0.8)
    near = small_pages(d, [(1, (1, refs[40])), (2, (2, refs[40]))])
    if small(d, 40, 1, key="viewer") is not None: d.bad("a viewer gets the picture of a page")
    passed("the pictures of the page on air and the next one, for a presenter: mean difference from LibreOffice's export %r of 255, and a viewer gets none" % near)

    began = time.monotonic(); shutil.copy(RUN + "/new.pptx", deck + "~"); os.replace(deck + "~", deck); before = began + 0.2; end = began + 60; seen = {x for x in saved(bundle, 40)}
    while True:
        d.feed("status", key="operator", ok=False); time.sleep(0.2)
        now = page(d, 40); files = glob.glob(bundle + "/assets/decks/*/")
        if len(files) == 2 and not os.listdir(RUN + "/tmp"): break
        if time.monotonic() > end: d.bad("the changed file is not taken: %r" % now)
    time.sleep(1.5); taken = time.monotonic(); now = page(d, 40)
    if (now["on_air"], now["pages"], now["notice"]) != (2, 5, ""): d.bad("after the change: %r" % now)
    marks.append((taken, fresh[1], "page 2 of the changed file")); time.sleep(1.2)
    with open(deck + "~", "wb") as f: f.write(open(made[40], "rb").read()[:9000])
    os.replace(deck + "~", deck); end = time.monotonic() + 30
    while not (now := page(d, 40))["notice"]:
        if time.monotonic() > end: d.bad("no word about the broken file")
        time.sleep(0.2)
    if now["on_air"] != 2 or now["pages"] != 5 or RUN in now["notice"]: d.bad("after the broken file: %r" % now)
    marks.append((time.monotonic(), fresh[1], "page 2 after a broken file")); time.sleep(1.2)
    took = d.stop(); left_behind("the show")
    look(film, marks, before, taken, refs[40][1], fresh[1])
    passed("a file cut in half is not used, the show goes on, and `page 40 show` says: %s" % now["notice"])
    passed("SIGTERM ends the daemon in %.1f s" % took)

    # ---- a restart converts nothing, even without the programs
    shutil.copy(RUN + "/new.pptx", deck); gone = dict(TMP, FREEMIX_SOFFICE="/nowhere", FREEMIX_PDFTOPPM="/nowhere", FREEMIX_MUTOOL="/nowhere")
    began = time.monotonic(); d = data_daemon.Daemon(p, bundle, "--presentation", "40=" + deck, extra=gone, wait=30); took = time.monotonic() - began; log = open(d.log).read()
    if "come from an earlier conversion" not in log: d.bad("the restart did not use the kept pages")
    if page(d, 40)["title"] != decks.SLIDES[0][0]: d.bad("no notes after the restart")
    d.stop(); passed("a restart uses the kept pages: ready in %.1f s with no converter installed" % took)

    # ---- hostile decks and missing programs
    say = []
    decks.make_bomb(RUN + "/bomb.pptx", made[40]); say.append(("a slide of 2 GiB in a %d KiB file" % (os.path.getsize(RUN + "/bomb.pptx") // 1024), *refused("bomb", RUN + "/bomb.pptx", "", 30)))
    decks.make_many(RUN + "/many.pptx", 10_000); say.append(("10,000 slides", *refused("many", RUN + "/many.pptx", "", 30)))
    open(RUN + "/noise.pdf", "wb").write(b"%PDF-1.7\n" + os.urandom(50_000)); say.append(("a PDF of noise", *refused("noise", RUN + "/noise.pdf", "", 60)))
    say.append(("no LibreOffice", *refused("office", made[40], "install LibreOffice", 30, {"FREEMIX_SOFFICE": "/nowhere"})))
    say.append(("no PDF tool", *refused("tool", made[43], "poppler", 30, {"FREEMIX_PDFTOPPM": "/nowhere", "FREEMIX_MUTOOL": "/nowhere"})))
    for what, why, took in say: passed("refused in %.1f s: %s: %s" % (took, what, why))
    decks.make_linked(RUN + "/linked.pptx", "http://127.0.0.1:%d" % web.server_port); hits = Web.hits
    Image.new("RGB", (64, 48), (255, 0, 0)).save(RUN + "/spy.png"); decks.make_linked(RUN + "/local.pptx", "file://" + RUN)
    d = data_daemon.Daemon(p, RUN + "/hostile.freemix", "--presentation", "40=%s/linked.pptx" % RUN, "--presentation", "41=%s/macro.odp" % RUN, "--presentation", "42=%s/local.pptx" % RUN, extra=TMP, wait=120); d.stop(); left_behind("the hostile decks")
    seen = gray(saved(RUN + "/hostile.freemix", 42)[0]); red = float(((seen[:, :, 0] > 200) & (seen[:, :, 1] < 60)).mean())
    if red > 0.001: fail("a picture linked from the server's own disk is on the slide (%.1f%% of it)" % (100 * red))
    if Web.hits != hits: fail("a linked picture was fetched")
    if os.path.exists(RUN + "/pwned"): fail("a macro ran")
    passed("a deck with a picture linked from the web is drawn without a single request, one linked from the server's own disk stays empty, and one with a macro on opening is drawn without running it (opened in a window by an office that allows macros, the same file runs it)")


def look(film, marks, before, taken, old, new):
    """The recording at each mark, and every frame of the change: it shows the old page or the new one, never anything else."""
    w, h = 480, 270
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", film, "-vf", "fps=20,scale=%d:%d:flags=area+accurate_rnd+full_chroma_int" % (w, h), "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True, check=True).stdout
    frames = numpy.frombuffer(raw, dtype=numpy.uint8).reshape(-1, h, w, 3).astype(numpy.int16)
    ref = {x: gray(x, w, h) for x in {m[1] for m in marks} | {old, new}}
    start = next((i for i in range(len(frames)) if differ(frames[i], ref[marks[0][1]])[0] < 4), None)
    if start is None: fail("page 1 is not in the recording")
    def index(at): return start + int(round((at - marks[0][0]) * 20))
    worst = 0.0
    for at, name, what in marks:
        k = index(at) + 14
        if k >= len(frames): fail("the recording ends before %s" % what)
        mean, _ = differ(frames[k], ref[name]); worst = max(worst, mean)
        if mean > 3: fail("%s on Program is off by %.2f of 255" % (what, mean))
        side = float(numpy.abs(frames[k][:, [0, -1]] - ref[name][:, [0, -1]]).mean())
        if side > 12: fail("%s has a line at the side of Program (%.1f of 255)" % (what, side))
    span = [(differ(f, ref[old])[0], differ(f, ref[new])[0]) for f in frames[index(before):index(taken)]]
    odd = max(min(a, b) for a, b in span); turned = next((i for i, (a, b) in enumerate(span) if b < a), None)
    apart = differ(ref[old], ref[new])[0]
    if turned is None or any(b > a for a, b in span[turned:]): fail("the changed page did not come, or went away again")
    if odd > apart / 2: fail("a frame during the change shows something else (%.2f)" % odd)
    passed("Program in FFmpeg's recording: %d moments match LibreOffice's export (worst mean difference %.2f of 255)" % (len(marks), worst))
    passed("a changed file replaces the deck on air %.1f s after it was saved, on the same page: each of %d frames shows the old or the new slide (at most %.2f off; the two differ by %.2f)" % (turned / 20 + 0.2, len(span), odd, apart))


try: show()
finally:
    for d in p.daemons:
        if d.child.poll() is None: d.child.kill(); d.child.wait()
