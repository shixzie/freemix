"""One run of zoom_chat.sh. Titles 6 to 8 belong to data feeds (file, file with private messages, webhook), title 5 to the social desk."""
import hashlib, hmac, http.client, json, os, time, urllib.parse
import web_daemon
from web_cdp import WORK, Failed

FEED, DESK = "zoom-feed-secret-0123456789", "zoom-desk-secret-9876543210"
CHATS = WORK + "/Zoom"


def passed(what): print("PASS " + what, flush=True)


def until(what, test, seconds=20):
    start = time.monotonic()
    while not test():
        if time.monotonic() - start > seconds: raise Failed("never: " + what)
        time.sleep(0.02)
    return time.monotonic() - start


class Show(web_daemon.Daemon):
    more_env = {"FREEMIXD_FEED_ZOOM": FEED, "FREEMIXD_SOCIAL_ZOOM": DESK}
    fresh = False

    def make_title(self):
        for number in ("5", "6", "7", "8") if self.fresh else ():
            self.agent("designs.create", {"title": number, "name": "Title " + number, "preset": "lower_third", "width": 1920, "height": 1080}, "edit")

    def words(self, number):
        rows = json.loads(self.cli("agent", "call", "titles.get", json.dumps({"title": str(number)}), "--control", "127.0.0.1:%d" % self.control, "--grant", "graphics-read"))["fields"]
        return tuple(str(f.get("text", f.get("value"))) for f in sorted(rows, key=lambda f: int(f["field"]))[:2])

    def shows(self, number, words, why):
        try: return until(why, lambda: self.words(number) == words)
        except Failed: raise Failed("%s: title %d shows %r; %s" % (why, number, self.words(number), self.agent("data.sources", {})["sources"]))

    def desk(self): return self.api("GET", "/v1/social/desk")[1]

    def row(self, text, where="pending"):
        found = []
        def look():
            found[:] = [r for r in self.desk()[where] if r["body"] == text]
            return found
        until("%r is %s at the desk" % (text, where), look)
        return found[0]

    def act(self, op, row, role="operator"):
        code, got = self.api("POST", "/v1/social/action", {"op": op, "platform": row["platform"], "source": row["source"], "message": row["message"]}, role="graphics" if op == "feature" else role)
        if code != 200: raise Failed("%s: %d %r" % (op, code, got))

    def post(self, path, body, secret, age=0, sign=None):
        body = json.dumps(body, ensure_ascii=False).encode() if not isinstance(body, bytes) else body
        stamp = str(int(time.time()) - age)
        mark = sign or "v0=" + hmac.new(secret.encode(), b"v0:" + stamp.encode() + b":" + body, hashlib.sha256).hexdigest()
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            began = time.monotonic()
            link.request("POST", path, body, {"Content-Type": "application/json", "x-zm-request-timestamp": stamp, "x-zm-signature": mark})
            answer = link.getresponse(); text = answer.read()
            self.slowest = max(getattr(self, "slowest", 0), time.monotonic() - began)
            return answer.status, text
        finally: link.close()


def said(ident, text, to="everyone", name="Zoë Webhook"):
    return {"event": "meeting.chat_message_sent", "event_ts": int(time.time() * 1000), "payload": {"account_id": "a", "object": {"id": "123", "chat_message": {
        "date_time": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()), "session_type": "attendee", "sender_name": name, "recipient_type": to, "message_id": ident, "message_content": text}}}}


def append(path, text):
    """As a program does that saves chat: it writes on at the end of the open file."""
    with open(path, "ab") as f: f.write(text.encode())


def run():
    Show.fresh = True
    Show("show", media=("--native-media",)).stop()
    Show.fresh = False
    meeting = CHATS + "/2026-12-24 10.00.00 Weekly"
    os.makedirs(meeting)
    chat = meeting + "/meeting_saved_new_chat.txt"
    append(chat, "10:00:00 From Ann to Everyone:\r\n\tbefore the show\r\n")
    fields = [{"field": 1, "column": "name", "kind": "text"}, {"field": 2, "column": "text", "kind": "text"}]
    def title(name, source, number): return {"id": name, "source": source, "input": number, "row": 0, "fields": fields}
    feeds, social = WORK + "/feeds.json", WORK + "/social.json"
    with open(feeds, "w") as f: json.dump({"version": 1, "sources": [
        {"id": "file", "zoom": {"folder": CHATS}, "interval_ms": 1000}, {"id": "whole", "zoom": {"folder": CHATS, "private_messages": True}, "interval_ms": 1000},
        {"id": "hook", "zoom": {"secret_env": "FREEMIXD_FEED_ZOOM"}}],
        "titles": [title("t-file", "file", 6), title("t-whole", "whole", 7), title("t-hook", "hook", 8)]}, f)
    with open(social, "w") as f: json.dump({"version": 1, "sources": [{"id": "saved", "zoom": {"folder": CHATS}}, {"id": "pushed", "zoom": {}, "secret_env": "FREEMIXD_SOCIAL_ZOOM"}],
        "title": {"input": 5, "fields": [{"field": 1, "source": "author"}, {"field": 2, "source": "message"}]}}, f)
    for path in (feeds, social): os.chmod(path, 0o600)
    show = Show("show", media=("--native-media", "--data-feeds", feeds, "--social", social))
    try:
        show.shows(6, ("Ann", "before the show"), "the chat saved before the start")
        append(chat, "10:00:05 From Bob to Everyone:\r\n\tHola Ñandú 😀\r\n\tsecond line\r\n")
        took = show.shows(6, ("Bob", "Hola Ñandú 😀 second line"), "a new message in the growing file")
        append(chat, "10:00:09 From Ann to Bob (Direct Message):\r\n\tnobody else\r\n")
        show.shows(7, ("Ann", "nobody else"), "the private message where the grant asks for it")
        if show.words(6) != ("Bob", "Hola Ñandú 😀 second line"): raise Failed("a private message reached title 6: %r" % (show.words(6),))
        passed("file, feed: a new message is on its title %.2f s after it is saved; a private one only on the title whose grant names private messages" % took)

        first = show.row("Hola Ñandú 😀 second line")
        if any("nobody else" in json.dumps(show.desk(), ensure_ascii=False) for _ in (0,)): raise Failed("a private message is at the desk")
        if show.words(5)[0] == "Bob": raise Failed("a waiting message is on title 5: %r" % (show.words(5),))
        link = http.client.HTTPConnection("127.0.0.1", show.port, timeout=10)
        link.request("POST", "/v1/pair", urllib.parse.urlencode({"code": show.ask("pair graphics")["typed"], "name": "graphics"}), {"Content-Type": "application/x-www-form-urlencoded", "Origin": show.url})
        show.keys["graphics"] = json.loads(link.getresponse().read())["token"]; link.close()
        show.act("approve", first); show.act("feature", show.row("Hola Ñandú 😀 second line", "approved"))
        show.shows(5, ("Bob", "Hola Ñandú 😀 second line"), "the featured message on the desk's title")
        show.act("hide", first); show.shows(5, ("", ""), "the desk's title without the hidden message")
        passed("file, desk: the message waits for a moderator like one from IRC, is featured and hidden again; the private one never appears")

        with open(chat, "wb") as f: f.write("10:30:00 From Cy to Everyone:\r\n\tstarted over\r\n".encode())
        show.shows(6, ("Cy", "started over"), "the file rewritten and shorter")
        later = CHATS + "/2026-12-24 12.00.00 Finals"
        os.makedirs(later); time.sleep(1.1)
        append(later + "/meeting_saved_chat.txt", "12:00:00\t From Dee to Everyone : the next meeting\n12:00:03\t From Dee to Bob(Privately) : hush\n")
        show.shows(6, ("Dee", "the next meeting"), "the next meeting's file, in the older layout")
        os.rename(later, WORK + "/gone")
        show.shows(6, ("Cy", "started over"), "the older chat once the newer is gone")
        passed("file: rewritten shorter, followed by the next meeting's folder in the older layout, and that folder taken away again")

        code, text = show.post("/v1/data/hook", {"event": "endpoint.url_validation", "event_ts": 1, "payload": {"plainToken": "qgg8vlvZRS6UYooatFL8Aw"}}, FEED)
        want = {"plainToken": "qgg8vlvZRS6UYooatFL8Aw", "encryptedToken": hmac.new(FEED.encode(), b"qgg8vlvZRS6UYooatFL8Aw", hashlib.sha256).hexdigest()}
        if code != 200 or json.loads(text) != want: raise Failed("the URL check: %d %r" % (code, text))
        if show.post("/v1/data/hook", said("m1", "over the webhook"), FEED)[0] != 200: raise Failed("a signed request was refused")
        took = show.shows(8, ("Zoë Webhook", "over the webhook"), "the pushed message")
        for why, wanted, sent in [
            ("a wrong signature", 401, lambda: show.post("/v1/data/hook", said("m2", "forged"), "x" * 26)),
            ("no signature", 401, lambda: show.post("/v1/data/hook", said("m2", "forged"), FEED, sign="v0=")),
            ("the desk's secret at the feed's door", 401, lambda: show.post("/v1/data/hook", said("m2", "forged"), DESK)),
            ("a request ten minutes old", 409, lambda: show.post("/v1/data/hook", said("m2", "forged"), FEED, age=600)),
            ("an unknown source", 401, lambda: show.post("/v1/data/file", said("m2", "forged"), FEED)),
            ("a signed URL check that would sign a request", 400, lambda: show.post("/v1/data/hook", {"event": "endpoint.url_validation", "payload": {"plainToken": "v0:1:{}"}}, FEED)),
            ("a body that is no JSON", 400, lambda: show.post("/v1/data/hook", b"{", FEED)),
            ("too many bytes", 413, lambda: show.post("/v1/data/hook", b" " * 70_000, FEED))]:
            code, _ = sent()
            if code != wanted: raise Failed("%s was answered %d, not %d" % (why, code, wanted))
        for ident, text, to in (("m1", "over the webhook", "everyone"), ("m3", "psst", "guest"), ("m4", "psst", "host")):
            if show.post("/v1/data/hook", said(ident, text, to), FEED)[0] != 200: raise Failed("a repeated or private message was not taken quietly")
        time.sleep(1)
        if show.words(8) != ("Zoë Webhook", "over the webhook"): raise Failed("title 8 changed: %r" % (show.words(8),))
        passed("webhook, feed: the URL check is answered as Zoom documents it, a signed message is on its title after %.2f s, and eight wrong requests, a repeat and private messages change nothing" % took)

        if show.post("/v1/social/zoom/pushed", said("d1", "for the desk"), DESK)[0] != 200: raise Failed("the desk's door")
        if show.post("/v1/social/zoom/pushed", said("d2", "psst", "guest"), DESK)[0] != 200: raise Failed("the desk's door, private")
        # More than the gate before the body lets a stranger send.
        long = json.dumps(said("d4", "a long one for the desk")).encode() + b" " * 6000
        code, text = show.post("/v1/social/zoom/pushed", long, DESK)
        if code != 200: raise Failed("a signed message of %d bytes at the desk's door was answered %d %r" % (len(long), code, text))
        show.row("a long one for the desk")
        code, _ = show.post("/v1/social/zoom/pushed", long, FEED)
        if code != 401: raise Failed("a long message with the feed's secret at the desk's door was answered %d" % code)
        if show.post("/v1/social/zoom/pushed", said("d3", "forged"), FEED)[0] != 401: raise Failed("the feed's secret opened the desk's door")
        row = show.row("for the desk")
        if "psst" in json.dumps(show.desk()): raise Failed("a private message is at the desk")
        show.act("approve", row); show.act("feature", show.row("for the desk", "approved")); show.shows(5, ("Zoë Webhook", "for the desk"), "the pushed message on the desk's title")
        passed("webhook, desk: a signed message waits for a moderator and is featured, one of more than 6,000 bytes waits too; a private one is dropped. The slowest answer took %.0f ms of Zoom's 3000" % (1000 * show.slowest))
        for name in (FEED, DESK):
            for path in (show.log.name, show.bundle + "/project.json"):
                if name in open(path, errors="replace").read(): raise Failed("a secret is in " + path)
        passed("no secret is in the log or the project")
    except Failed:
        print(open(show.log.name).read()[-1500:]); raise
    finally: show.stop()


try: run()
except Failed as why:
    print("FAIL %s" % why); raise SystemExit(1)
