"""A title made while the real freemixd runs, edited again after a normal restart and after SIGKILL.

`freemix-cli agent call designs.create` makes it, as the web title editor's users have it made; its
text is then read and changed, and its design renamed, after each restart. No media, no browser.
"""
import html, json, os, re, signal, sys, time, urllib.parse
from web_daemon import Daemon
from web_cdp import Failed


def check(what, good, more=""):
    print(("ok   " if good else "FAIL ") + what + ("" if good else "  " + str(more)[:2500]), flush=True)
    if not good:
        raise Failed(what)


def read(d, method, grant):
    return json.loads(d.cli("agent", "call", method, json.dumps({"title": str(d.title)}), "--control", "127.0.0.1:%d" % d.control, "--grant", grant, key="admin"))


def text_of(d):
    got = read(d, "titles.get", "graphics-read")
    return got, got["fields"][0]["text"] if got.get("fields") else None


def opened(d):
    """Titles open one a tick, so a new daemon gets a moment."""
    end = time.monotonic() + 5
    while True:
        try:
            return text_of(d)
        except Failed as why:
            if "not_ready" not in str(why) or time.monotonic() > end:
                raise
            time.sleep(0.05)


def edit(d, text):
    got, _ = text_of(d)
    d.agent("titles.setFields", {"title": str(d.title), "titleRevision": got["titleRevision"], "fields": [{"field": got["fields"][0]["field"], "text": text}]}, "edit")
    check("its text is changed to %r" % text, text_of(d)[1] == text, text_of(d)[0])


def page(d, *paths):
    """The title editor as a signed-in browser gets it, or the pages at `paths`."""
    jar = {}

    def fetch(method, path, form=None):
        link = d.connect()
        link.request(method, path, urllib.parse.urlencode(form) if form else None, {"Cookie": "; ".join("%s=%s" % c for c in jar.items()),
            "Origin": d.url, "Content-Type": "application/x-www-form-urlencoded"})
        answer = link.getresponse()
        for line in answer.headers.get_all("Set-Cookie") or []:
            name, value = line.split(";", 1)[0].split("=", 1)
            jar[name] = value
        body = answer.read().decode()
        link.close()
        return answer.status, body

    csrf = re.search(r"name='csrf' value='([0-9a-f]+)'", fetch("GET", "/pair")[1]).group(1)
    code, _ = fetch("POST", "/login", {"csrf": csrf, "page": "/status", "token": d.keys["operator"]})
    check("the browser signs in", code in (302, 303), code)
    return [fetch("GET", path) for path in paths] if paths else fetch("GET", "/titles?input=%d&lang=en" % d.title)


def filed():
    """A title from a template file, with a daemon that reads no media files."""
    class Filed(Daemon):
        def start(self):
            if not os.path.exists(self.bundle):
                self.cli("new", self.bundle)
                path = self.bundle + "/project.json"
                with open(path) as f:
                    whole = json.load(f)
                row = next(r for r in whole["project"]["inputs"] if r["id"]["value"] == 3)
                row.update(kind={"Title": {"title": {"template_uri": "asset://titles/lower.fmtitle", "field_revision": 0, "fields": []}}}, name="Lower third")
                with open(path, "w") as f:
                    json.dump(whole, f)
            super().start()

        def make_title(self):
            pass
    d = Filed("filed", media=("--sim", "--locale-dir", "locale"))
    try:
        # The daemon looks at its inputs in its first tick, and the web page answers before that.
        began = time.monotonic()
        while "--native-media" not in page(d, "/inputs?lang=en")[0][1] and time.monotonic() < began + 3:
            time.sleep(0.2)
        print("info the reason was on the page %.2f s after the start" % (time.monotonic() - began), flush=True)
        for (code, body), (lang, said) in zip(page(d, *("/inputs?lang=" + l for l in ("en", "es", "ar"))), (
                ("en", "This title's file is read only when the server runs with --native-media."),
                ("es", "El archivo de este r\u00f3tulo solo se lee cuando el servidor funciona con --native-media."),
                ("ar", "\u0644\u0627 \u064a\u064f\u0642\u0631\u0623 \u0645\u0644\u0641 \u0647\u0630\u0627 \u0627\u0644\u0639\u0646\u0648\u0627\u0646"))):
            text = html.unescape(re.sub(r"(?s)<(script|style).*?</\1>|<[^>]+>|\s+", " ", body))
            check("the inputs page says in %s why the title is empty, once" % lang, code == 200 and text.count(said) == 1, (code, text.partition("Lower third")[2][:400]))
    finally:
        d.child.kill()


def main():
    d = Daemon("restart")
    try:
        edit(d, "Before")
        for n, (how, name) in enumerate(((signal.SIGTERM, "a normal stop"), (signal.SIGKILL, "SIGKILL"), (signal.SIGTERM, "another stop"))):
            before = text_of(d)[1]
            d.child.send_signal(how)
            d.child.wait(30)
            d.link = None
            d.start()
            got, text = opened(d)
            check("after %s the title is open with its text" % name, text == before, got)
            code, body = page(d)
            shown = re.sub(r"(?s)<(script|style).*?</\1>|<[^>]+>|\s+", " ", body)
            check("after %s the web page has its editor" % name, code == 200 and before in shown and " Save " in shown and "template is not loaded" not in shown, (code, shown[:600]))
            edit(d, "After %d" % n)
            d.agent("designs.rename", {"title": str(d.title), "name": "Third %d" % n}, "edit")
            check("its design is edited too", read(d, "designs.get", "graphics-read")["name"] == "Third %d" % n)
        print("PASS title_restart")
    finally:
        d.child.kill()


try:
    filed()
    main()
except Failed as why:
    print("FAIL title_restart: %s" % str(why)[:900])
    sys.exit(1)
