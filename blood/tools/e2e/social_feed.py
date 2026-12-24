"""One run of social_feed.sh. Title 5 belongs to the social desk, title 6 to a data feed; both were made in the designer."""
import http.client, io, json, os, socket, time, urllib.parse
import numpy
from PIL import Image
import web_daemon
from web_cdp import WORK, Failed


def passed(what): print("PASS " + what, flush=True)


def until(what, test, seconds=20):
    """How long it took, in seconds."""
    start = time.monotonic()
    while not test():
        if time.monotonic() - start > seconds: raise Failed("never: " + what)
        time.sleep(0.02)
    return time.monotonic() - start


class Show(web_daemon.Daemon):
    fresh = False

    def make_title(self):
        if self.fresh:
            for number in ("5", "6"):
                self.agent("designs.create", {"title": number, "name": "Title " + number, "preset": "lower_third", "width": 1920, "height": 1080}, "edit")

    def words(self, number):
        rows = json.loads(self.cli("agent", "call", "titles.get", json.dumps({"title": str(number)}), "--control", "127.0.0.1:%d" % self.control, "--grant", "graphics-read", key="admin"))["fields"]
        return tuple(str(f.get("text", f.get("value"))) for f in sorted(rows, key=lambda f: int(f["field"]))[:2])

    def desk(self, role="operator"): return self.api("GET", "/v1/social/desk", role=role)

    def act(self, op, row, role="operator"):
        code, got = self.api("POST", "/v1/social/action", {"op": op, "platform": row["platform"], "source": row["source"], "message": row["message"]}, role=role)
        if code != 200: raise Failed("%s: %d %r" % (op, code, got))

    def row(self, text, where="pending"):
        found = []
        def look():
            code, view = self.desk()
            if code != 200: raise Failed("the desk: %d %r" % (code, view))
            found[:] = [r for r in view[where] if r["body"] == text]
            return found
        until("%r is %s" % (text, where), look, 40)
        return found[0]

    def picture(self):
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            link.request("GET", "/api/monitor/program", headers={"Authorization": "Bearer " + self.keys["viewer"]})
            answer = link.getresponse(); data = answer.read()
        finally: link.close()
        if answer.status != 200: raise Failed("the picture of Program: %d" % answer.status)
        return numpy.asarray(Image.open(io.BytesIO(data)).convert("RGB"), dtype=numpy.int16)


class Caster:
    def __init__(self):
        self.link = socket.create_connection(("127.0.0.1", 6678), timeout=20)
        self.lines = self.link.makefile("rb")
        self.send("NICK caster"); self.send("USER caster 0 * :Caster")
        self.reads(" 001 "); self.send("JOIN #show"); self.reads(" 366 ")

    def send(self, line): self.link.sendall(line.encode() + b"\r\n")

    def reads(self, wanted):
        while True:
            line = self.lines.readline().decode("utf-8", "replace")
            if not line: raise Failed("InspIRCd closed the caster's connection")
            if line.startswith("PING"): self.send("PONG" + line[4:].strip())
            if wanted in line: return line

    def say(self, text): self.send("PRIVMSG #show :" + text)


def far(a, b): return int((numpy.abs(a - b).max(axis=2) > 40).sum())


def run():
    Show.fresh = True
    Show("show", media=("--native-media",)).stop()
    Show.fresh = False
    feeds, social = WORK + "/feeds.json", WORK + "/social.json"
    fields = [{"field": 1, "column": "author", "kind": "text"}, {"field": 2, "column": "message", "kind": "text"}]
    with open(feeds, "w") as f: json.dump({"version": 1, "sources": [{"id": "wall", "social": {"rows": 5}}], "titles": [{"id": "newest", "source": "wall", "input": 6, "row": 0, "when_missing": "clear", "fields": fields}]}, f)
    with open(social, "w") as f: json.dump({"version": 1, "sources": [{"id": "chat", "irc": {"url": "wss://wall.example.test:6698/", "channel": "#show", "nick": "freemix"}}],
                                            "title": {"input": 5, "fields": [{"field": 1, "source": "author"}, {"field": 2, "source": "message"}]}}, f)
    for path in (feeds, social): os.chmod(path, 0o600)
    caster = Caster()
    show = Show("show", media=("--native-media", "--data-feeds", feeds, "--social", social))
    try:
        until("the daemon is in the channel", lambda: show.desk()[1]["sources"][0]["state"] == "live", 40)
        # The IRC server tells everybody in the channel who joined.
        caster.reads(":freemix!"); caster.say("Hola Ñandú")
        first = show.row("Hola Ñandú"); show.ask("cut 6"); time.sleep(1.5)
        if show.words(6) != ("", ""): raise Failed("a waiting message is on the title: %r" % (show.words(6),))
        if show.desk("viewer")[0] != 403: raise Failed("a viewer reads the desk")
        empty = show.picture()
        passed("a message from InspIRCd waits for a moderator and is on no title; a viewer sees no desk")

        on, off = [], []
        def shown(words, why): return until(why, lambda: show.words(6) == words)
        show.act("approve", first); on.append(shown(("caster", "Hola Ñandú"), "the approved message on title 6"))
        until("the message in the picture of Program", lambda: far(show.picture(), empty) > 100, 5)
        show.act("hide", first); off.append(shown(("", ""), "title 6 without the hidden message"))
        until("the picture of Program without the message", lambda: far(show.picture(), empty) < 20, 5)
        passed("data feed: approved, the message is on the designer title and on Program after %.2f s; hidden again, it is off both after %.2f s" % (on[0], off[0]))

        show.act("unhide", first); on.append(shown(("caster", "Hola Ñandú"), "the message again"))
        caster.say("=SUM(A1) & <b>two</b>"); second = show.row("=SUM(A1) & <b>two</b>"); time.sleep(1)
        if show.words(6)[1] != "Hola Ñandú": raise Failed("a second message that waits changed the title")
        show.act("approve", second); on.append(shown(("caster", "=SUM(A1) & <b>two</b>"), "the newest message"))
        show.act("hide", second); off.append(shown(("caster", "Hola Ñandú"), "the message before"))
        show.act("hide", first); off.append(shown(("", ""), "an empty title"))
        passed("data feed: the newest approved message is shown as plain text, and hiding it brings back the one before, then nothing")

        link = http.client.HTTPConnection("127.0.0.1", show.port, timeout=10)
        link.request("POST", "/v1/pair", urllib.parse.urlencode({"code": show.ask("pair graphics")["typed"], "name": "graphics"}),
                     {"Content-Type": "application/x-www-form-urlencoded", "Origin": show.url})
        answer = link.getresponse(); got = answer.read(); link.close()
        if answer.status != 200: raise Failed("pairing: %d %r" % (answer.status, got))
        show.keys["graphics"] = json.loads(got)["token"]
        show.act("unhide", first)
        show.act("feature", first, "graphics"); on.append(until("the featured message on title 5", lambda: show.words(5) == ("caster", "Hola Ñandú")))
        show.act("hide", first); off.append(until("title 5 without it", lambda: show.words(5) == ("", "")))
        shown(("", ""), "title 6 without it")
        passed("social desk: its own title, made in the designer, shows a featured message after %.2f s and loses it %.2f s after hiding" % (on[-1], off[-1]))
        print("  on after %s s, off after %s s" % (", ".join("%.2f" % t for t in on), ", ".join("%.2f" % t for t in off)))
    except Failed:
        print(open(show.log.name).read()[-1500:])
        print("  the desk: %s" % json.dumps(show.desk()[1])[:900]); raise
    finally:
        show.stop(); caster.link.close()


try: run()
except Failed as why:
    print("FAIL %s" % why); raise SystemExit(1)
