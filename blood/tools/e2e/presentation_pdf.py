"""The parts of presentation_input.sh that need no LibreOffice: PDFs whose pages are four areas of known colour, written here.

FM_PDF_TOOLS names the tools that are here. What a page must look like is known from the colours that were put into it, so nothing but
FFmpeg reads the pictures. FM_DECK_WRONG=page draws the third page in the colours of the fourth, and then the script must fail."""
import glob, os, shutil, subprocess, time
from program_film import film_parts

import data_daemon
from presentation_lib import *

COLOURS = [(200, 60, 50), (50, 160, 70), (60, 90, 190), (210, 180, 60), (150, 70, 170)]
PAGES, W, H = 4, 32, 18
HIDE = {"poppler": "FREEMIX_PDFTOPPM", "MuPDF": "FREEMIX_MUTOOL"}
TOOLS = os.environ["FM_PDF_TOOLS"].split(",")
WRONG = os.environ.get("FM_DECK_WRONG", "")


def areas(deck, k):
    """Page k of deck 0 or 1: top left, top right, bottom left, bottom right. No two pages of both decks are alike."""
    return [COLOURS[(k + q * (1 + deck)) % 5] for q in range(4)]


def make_pdf(path, deck):
    parts = ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Count %d /Kids [%s] >>" % (PAGES, " ".join("%d 0 R" % (3 + 2 * k) for k in range(PAGES)))]
    for k in range(PAGES):
        shown = 3 if WRONG == "page" and k == 2 else k
        draw = "".join("%.4f %.4f %.4f rg %d %d 480 270 re f\n" % (*(c / 255 for c in colour), 480 * (q % 2), 270 * (1 - q // 2)) for q, colour in enumerate(areas(deck, shown)))
        parts += ["<< /Type /Page /Parent 2 0 R /MediaBox [0 0 960 540] /Contents %d 0 R >>" % (4 + 2 * k), "<< /Length %d >>\nstream\n%sendstream" % (len(draw), draw)]
    out, places = b"%PDF-1.4\n", []
    for i, part in enumerate(parts):
        places.append(len(out)); out += b"%d 0 obj\n%s\nendobj\n" % (i + 1, part.encode())
    table = "xref\n0 %d\n0000000000 65535 f \n%s" % (len(parts) + 1, "".join("%010d 00000 n \n" % at for at in places))
    out += ("%strailer\n<< /Size %d /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n" % (table, len(parts) + 1, len(out))).encode()
    with open(path, "wb") as f: f.write(out)


def pictures(path, more="", data=None):
    """Every picture of a file, or of `data`, as the colours in the middle of its four areas."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0" if data else path, "-vf", "%sscale=%d:%d:flags=area+accurate_rnd+full_chroma_int,format=rgb24" % (more, W, H), "-f", "rawvideo", "-"], input=data, capture_output=True, check=True).stdout
    size = W * H * 3
    if not raw or len(raw) % size: fail("FFmpeg reads no picture from %s" % os.path.basename(path))
    spots = [(y * W + x) * 3 for y in (4, 13) for x in (8, 23)]
    return [[tuple(raw[at + s:at + s + 3]) for s in spots] for at in range(0, len(raw), size)]


def off(seen, wanted): return max(abs(a - b) for one, two in zip(seen, wanted) for a, b in zip(one, two))


def drawn(what, pages, deck):
    if len(pages) != PAGES: fail("%s: %d pages of %d" % (what, len(pages), PAGES))
    worst = max(off(pictures(path)[0], areas(deck, k)) for k, path in enumerate(pages))
    if worst > 4: fail("%s: a page is off by %d of 255" % (what, worst))
    return worst


def wall():
    """Whether this user may have a network of its own, which the converters get where they can."""
    return subprocess.run(["unshare", "-rn", "true"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0


def show():
    first, second = RUN + "/first.pdf", RUN + "/second.pdf"
    make_pdf(first, 0); make_pdf(second, 1)
    for tool in TOOLS:
        others = {HIDE[t]: "/nowhere" for t in HIDE if t != tool}
        bundle = "%s/%s.freemix" % (RUN, tool)
        d = data_daemon.Daemon(p, bundle, "--presentation", "40=" + first, extra=dict(TMP, **others), wait=90)
        d.stop()    # all that it said is in the file only then
        with open(d.log) as f: log = f.read()
        if log.count("pages were drawn by the installed converters") != 1: d.bad("the deck was not drawn")
        if wall() and "no network wall" in log: d.bad("the converters had no network wall")
        left_behind(tool)
        passed("%s draws a PDF of four pages: every area has its colour (at most %d of 255 off), and nothing stays in the temporary folder" % (tool, drawn(tool, saved(bundle, 40), 0)))

    # ---- on air: turning, a changed file, a broken one
    deck, bundle, film = RUN + "/air.pdf", RUN + "/air.freemix", RUN + "/air.mkv"
    shutil.copy(first, deck); data_daemon.new_show(bundle)
    d = data_daemon.Daemon(p, bundle, "--presentation", "40=" + deck, "--record-program", film, "--record-on-start", extra=TMP, wait=90)

    def on_air(number, deck=0):
        """Goes on when the page is on Program, however long a busy machine takes to load it."""
        end, seen = time.monotonic() + 60, None
        while True:
            now, (status, png) = page(d, 40), d.http("GET", "/api/monitor/program", key="viewer")
            if status == 200: seen = pictures("the monitor", data=png)[0]
            if now["on_air"] == number and seen and off(seen, areas(deck, number - 1)) <= 24: break
            if time.monotonic() > end: d.bad("page %d is not on Program after 60 s: %r, %r" % (number, now, seen))
            time.sleep(0.2)
        if now["pages"] != PAGES: d.bad("%r" % now)
        return now
    d.cut(1); time.sleep(1); d.cut(40); on_air(1)
    for number in range(2, PAGES + 1): d.feed("page", "40", "next", key="operator"); on_air(number)
    d.feed("page", "40", "2", key="operator"); on_air(2)
    began = time.monotonic(); shutil.copy(second, deck + "~"); os.replace(deck + "~", deck)
    while len(glob.glob(bundle + "/assets/decks/*/")) != 2 or os.listdir(RUN + "/tmp"):
        if time.monotonic() > began + 60: d.bad("the changed file is not taken: %r" % page(d, 40))
        d.feed("status", key="operator", ok=False); time.sleep(0.2)
    if on_air(2, 1)["notice"]: d.bad("after the change: %r" % page(d, 40))
    with open(deck + "~", "wb") as f: f.write(b"%PDF-1.7\n" + os.urandom(50_000))
    os.replace(deck + "~", deck); end = time.monotonic() + 30
    while not (now := page(d, 40))["notice"]:
        if time.monotonic() > end: d.bad("no word about the broken file")
        time.sleep(0.2)
    if now["on_air"] != 2 or now["pages"] != PAGES or RUN in now["notice"]: d.bad("after the broken file: %r" % now)
    time.sleep(1); d.stop(); left_behind("the show")

    # Each picture of the recording is one of the eight pages or none; from page 1 on it must be one, and they must come in this order.
    names = {"%s %d" % (("old", "new")[deck], k + 1): areas(deck, k) for deck in (0, 1) for k in range(PAGES)}
    # A recorder that falls far behind goes on in a second file.
    parts = film_parts(film)
    seen, count, worst, black = [], 0, 0, 0
    for picture in (one for part in parts for one in pictures(part, "fps=20,")):
        if not seen: black += max(max(colour) for colour in picture) <= 24
        name, how = min(((n, off(picture, colours)) for n, colours in names.items()), key=lambda x: x[1])
        if how > 24:
            if seen: fail("Program shows something that is no page after %r (%d of 255 off the nearest, %s)" % (seen, how, name))
            continue
        count += 1; worst = max(worst, how)
        if seen[-1:] != [name]: seen.append(name)
    wanted = ["old 1", "old 2", "old 3", "old 4", "old 2", "new 2"]
    print("info Program was black for %.1f s of the film before the first page, in %d file(s)" % (black / 20, len(parts)), flush=True)
    if seen != wanted: fail("Program shows %r, not %r" % (seen, wanted))
    passed("on Program in FFmpeg's recording the pages follow each other as turned, a changed file replaces the page on air without any other picture between, "
           "and a broken file changes nothing (%d pictures, at most %d of 255 off); it is told: %s" % (count, worst, now["notice"]))

    # ---- a restart converts nothing, even without the programs
    shutil.copy(second, deck); gone = dict(TMP, FREEMIX_SOFFICE="/nowhere", FREEMIX_PDFTOPPM="/nowhere", FREEMIX_MUTOOL="/nowhere")
    d = data_daemon.Daemon(p, bundle, "--presentation", "40=" + deck, extra=gone, wait=30)
    now = page(d, 40); d.stop()
    with open(d.log) as f: log = f.read()
    if "come from an earlier conversion" not in log or now["pages"] != PAGES: d.bad("the restart did not use the kept pages")
    passed("a restart uses the kept pages with no converter installed (at most %d of 255 off)" % drawn("the restart", saved(bundle, 40), 1))

    # ---- files that are refused before any converter runs, or by it
    say = []
    make_many(RUN + "/few.pptx", 3); make_bomb(RUN + "/bomb.pptx", RUN + "/few.pptx"); make_many(RUN + "/many.pptx", 10_000)
    with open(RUN + "/noise.pdf", "wb") as f: f.write(b"%PDF-1.7\n" + os.urandom(50_000))
    say.append(("a slide of 2 GiB in a small file", *refused("bomb", RUN + "/bomb.pptx", "", 30)))
    say.append(("10,000 slides", *refused("many", RUN + "/many.pptx", "", 30)))
    say.append(("a PDF of noise", *refused("noise", RUN + "/noise.pdf", "", 60)))
    say.append(("no LibreOffice", *refused("office", RUN + "/few.pptx", "install LibreOffice", 30, {"FREEMIX_SOFFICE": "/nowhere"})))
    say.append(("no PDF tool", *refused("tool", first, "poppler", 30, {"FREEMIX_PDFTOPPM": "/nowhere", "FREEMIX_MUTOOL": "/nowhere"})))
    for what, why, took in say: passed("refused in %.1f s: %s: %s" % (took, what, why))


try: show()
finally: end_daemons()
