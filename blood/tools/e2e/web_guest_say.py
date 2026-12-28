"""The Guests page's script and a message that waits for the project's disk. Started by web_guest_say.sh.

It judges times. One that fails while the machine itself was late says nothing about the page: NO VERDICT, and 75.
"""
import json, re, sys, threading, time, urllib.parse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from web_cdp import Failed, check, story, wait


def source(name):
    with open("pkgs/gateway/%s.blood" % name, encoding="utf-8") as f:
        return f.read()


SCRIPT = re.search(r'const DESK_SCRIPT: str = r##"(.*?)"##', source("desk"), re.S).group(1)
WAITS = re.search(r'const GUEST_SAY_WAITS: str = "(.*?)"\n', source("guests")).group(1)
UNSENT = "|".join(re.search(r'room_no\("(The message was not sent: [^"]*)", "([^"]*)"\)', source("guests")).groups())
OPEN, SENT = "The show did not confirm the message. Look before you repeat it.", "The message was sent."
english = lambda words: words.split("|")[0]
LATE = 0.25   # "within two seconds" has half a second to spare beside the page's pause of 1.5 s
PACE = """{let last=performance.now(),worst=0;const now=()=>performance.now()-last-100;
setInterval(()=>{worst=Math.max(worst,now());last=performance.now();},100);
window.fmLate=()=>Math.max(worst,now())/1000;window.fmFresh=()=>{worst=0;last=performance.now();};}"""
PAGE = ("<!doctype html><html lang='en'><meta charset='utf-8'><title>t</title><p id='link'></p><p id='say'></p><div id='desk' data-page='/guests' data-key='k'>"
        "<section data-row='chat' data-lobby='1'><input name='body'><button data-op='guest-say'>Send</button></section>"
        "<section data-row='ana'><button data-op='guest-mic'>Mute</button></section></div><script>%s</script><script>%s</script></html>" % (PACE, SCRIPT)).encode()


class Show(ThreadingHTTPServer):
    """Answers a message with 202 for `ready` seconds after its first question, and then with `end`."""
    daemon_threads = True

    def __init__(self, ready, end):
        super().__init__(("127.0.0.1", 0), Answer)
        self.ready, self.end, self.asked, self.began = ready, end, [], None
        threading.Thread(target=self.serve_forever, daemon=True).start()

    def since(self):
        return time.monotonic() - self.began if self.began else 0

    def reply(self, form):
        if form["op"] != "guest-say":
            return 200, {"ok": True, "why": ""}
        self.began = self.began or time.monotonic()
        self.asked.append((self.since(), form["once"], form["body"]))
        if self.since() < self.ready:
            return 202, {"ok": False, "why": WAITS}
        return 200, self.end


class Answer(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def answer(self, status, kind, body):
        self.send_response(status)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        self.answer(200, "text/html; charset=utf-8", PAGE)

    def do_POST(self):
        text = self.rfile.read(int(self.headers["Content-Length"])).decode()
        status, body = self.server.reply(dict(urllib.parse.parse_qsl(text, keep_blank_values=True)))
        self.answer(status, "application/json", json.dumps(body).encode())


class Pace:
    """How late this program was at worst with a step of a tenth of a second. The page counts the same for itself."""

    def __init__(self):
        self.fresh()
        threading.Thread(target=self.count, daemon=True).start()

    def fresh(self):
        self.worst, self.last = 0, time.monotonic()

    def late(self):
        return max(self.worst, time.monotonic() - self.last - 0.1)

    def count(self):
        while True:
            time.sleep(0.1)
            self.worst, self.last = self.late(), time.monotonic()


def write(page, words):
    """As if typed: the page keeps what somebody types, and refreshes the rest."""
    page.run("(()=>{const f=document.querySelector('input');f.value=%s;f.dispatchEvent(new Event('input',{bubbles:true}));document.querySelector('[data-op=guest-say]').click();})()" % json.dumps(words))


def run(browser, held):
    context, pace = browser.context(), Pace()

    def timed(show, page, step, by=None):
        """A step that judges a time. `by`: seconds after the first question by which a machine in time has begun it."""
        began = show.since()
        try:
            step()
        except Failed as why:
            late = max(pace.late(), page.safe("fmLate()") or 0)
            if late <= LATE and (by is None or began <= by):
                raise
            print("NO VERDICT: %s; the machine was up to %.1f s late, and this step began %.1f s after the first question" % (why, late, began), flush=True)
            sys.exit(75)

    def send(ready, end):
        show = Show(ready, end)
        held.append(show.shutdown)
        page = browser.page(context)
        pace.fresh()
        timed(show, page, lambda: page.open("http://127.0.0.1:%d/guests" % show.server_port))
        timed(show, page, lambda: wait("the page is live", 10, lambda: page.run("document.getElementById('desk').dataset.link==='live'")))
        page.run("fmFresh()")
        pace.fresh()
        write(page, "Stand by")
        return show, page

    said = lambda page: page.run("document.getElementById('say').textContent")
    field = lambda page: page.run("document.querySelector('input').value")

    # The guests have it four seconds after the press. "Not sent yet" is wrong from then on.
    show, page = send(4, {"ok": True, "why": ""})
    timed(show, page, lambda: wait("it says that the message waits", 3, lambda: said(page) == english(WAITS)), 1)
    page.run("document.querySelector('[data-op=guest-mic]').click()")
    timed(show, page, lambda: wait("another button works meanwhile and is answered beside it", 3, lambda: said(page) == english(WAITS) + " Done."), 1)
    write(page, "The next one")
    timed(show, page, lambda: wait("a second message is refused in words", 3, lambda: said(page).endswith("This one was not sent.")), 1)
    check("and stays in the field", field(page) == "The next one")
    timed(show, page, lambda: wait("it says that the message was sent", 12, lambda: said(page) == SENT))
    late = show.since() - show.ready
    timed(show, page, lambda: check("within two seconds of that being true", late < 2, "%.1f s, asked at %s" % (late, " ".join("%.1f" % at for at, _, _ in show.asked))))
    check("it was one message with one key", len({row[1:] for row in show.asked}) == 1 and show.asked[0][2] == "Stand by", str(len(show.asked)))
    check("the next message is still in the field", field(page) == "The next one")
    page.close()

    # The show gives it up after eight seconds, and that is what the page says.
    show, page = send(8, {"ok": False, "why": UNSENT})
    timed(show, page, lambda: wait("it says that the message was not sent", 13, lambda: said(page) == english(UNSENT)))
    check("not before the show said so, and the text stays", show.since() >= 8 and field(page) == "Stand by", "%.1f s" % show.since())
    page.close()

    # A show that never says how it ended.
    show, page = send(3600, None)
    timed(show, page, lambda: wait("it says at last that nobody confirmed it", 16, lambda: said(page) == OPEN))
    check("after a question later than the show's limit, and the text stays", show.asked[-1][0] > 8.5 and field(page) == "Stand by",
          "%d questions, the last after %.1f s" % (len(show.asked), show.asked[-1][0]))
    asked = len(show.asked)
    time.sleep(2)
    check("then it asks no more", len(show.asked) == asked and said(page) == OPEN)
    return "a message that waits, one that is given up and one that nobody confirms"


story(run)
