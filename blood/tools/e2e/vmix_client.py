"""An independent vMix client in plain Python: HTTP, the state document through
expat, and many TCP connections at once. Usage: vmix_client.py HTTP_PORT TCP_PORT NAMES.
vmix_daemon.py imports it and sets the ports."""
import re
import selectors
import socket
import statistics
import sys
import time
import urllib.error
import urllib.parse
import urllib.request
import xml.etree.ElementTree as ET

HTTP, TCP, NAMES = 0, 0, []
CUTS = 240
HELLO = b"VERSION OK 29.0.0.1\r\n"
DONE = b"FUNCTION OK Completed\r\n"
# What a vMix 29.0.0.47 sends, in its order.
TOP = ["version", "edition", "preset", "inputs", "outputs", "overlays", "preview", "active", "fadeToBlack", "transitions", "recording", "external",
       "streaming", "playList", "multiCorder", "fullscreen", "mix", "audio", "dynamic"]
INPUT = ["key", "number", "type", "title", "shortTitle", "state", "position", "duration", "loop"]
EXTENSION = "{urn:freemix:vmix-extension:1}show"


def check(ok, what, *seen):
    if not ok:
        print("FAIL", what, *[repr(s)[:600] for s in seen])
        sys.exit(1)


def http(query, token="probe-operator"):
    request = urllib.request.Request(f"http://127.0.0.1:{HTTP}/api/?{query}")
    if token:
        request.add_header("Authorization", f"Bearer {token}")
    try:
        with urllib.request.urlopen(request, timeout=10) as reply:
            return reply.status, reply.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def call(function, token="probe-operator", **parameters):
    return http(urllib.parse.urlencode({"Function": function, **parameters}), token)


def state(token="probe-operator"):
    status, body = http("", token)
    check(status == 200, "state document", status, body)
    return ET.fromstring(body)


class Line:
    """One TCP connection. Everything it receives is kept until asked for."""

    def __init__(self, greet=True, buffer=None):
        self.sock = socket.socket()
        if buffer:
            self.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, buffer)
        self.sock.settimeout(10)
        self.sock.connect(("127.0.0.1", TCP))
        self.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.held = b""
        if greet:
            self.expect(HELLO)

    def say(self, text):
        self.sock.sendall(text.encode() + b"\r\n")

    def take(self, size):
        while len(self.held) < size:
            got = self.sock.recv(65536)
            check(got, "connection closed early", self.held)
            self.held += got
        out, self.held = self.held[:size], self.held[size:]
        return out

    def line(self):
        while b"\r\n" not in self.held:
            got = self.sock.recv(65536)
            check(got, "connection closed early", self.held)
            self.held += got
        return self.take(self.held.index(b"\r\n") + 2)

    def expect(self, wanted):
        have = self.take(len(wanted))
        check(have == wanted, "TCP bytes", have, wanted)

    def ask(self, text, wanted):
        self.say(text)
        self.expect(wanted)

    def silent(self, seconds=0.15):
        self.sock.settimeout(seconds)
        try:
            more = self.sock.recv(65536)
            check(False, "unexpected bytes", self.held + more)
        except TimeoutError:
            check(not self.held, "unexpected bytes", self.held)
        self.sock.settimeout(10)

    def until(self, wanted, seconds=3):
        end, seen = time.monotonic() + seconds, []
        while time.monotonic() < end:
            seen.append(self.line())
            if seen[-1] == wanted:
                return seen
        check(False, "a line that should come", seen[-5:], wanted)

    def told(self, text, wanted, seconds=3):
        """A function that a subscriber asks for: `wanted` is its last subscription line. No order is promised between that line and the answer."""
        self.say(text)
        seen = self.until(wanted, seconds)
        arrived = time.perf_counter()
        if DONE not in seen:
            seen += self.until(DONE, seconds)
        check(seen.count(DONE) == 1 and seen.count(wanted) == 1, "one answer and one line", text, seen)
        return [line for line in seen if line != DONE], arrived


def document():
    status, body = http("", None)
    check(status == 401, "a caller without a token", status, body)
    root = state("probe-viewer")
    own = [child.tag for child in root]
    check(own[-1] == EXTENSION and not any("urn:freemix" in tag for tag in own[:-1]), "FreeMix data in its own namespace", own)
    seen = list(dict.fromkeys(own[:-1]))
    check(seen == TOP, "elements of the document", seen)
    for item in root.find("inputs"):
        check(list(item.attrib)[:9] == INPUT, "attributes of an input", list(item.attrib))
        check(re.fullmatch(r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}", item.get("key")), "key of an input", item.get("key"))
        check(item.get("state") in ("Paused", "Running", "Completed") and item.get("loop") in ("True", "False"), "state of an input", item.attrib)
    check([child.tag for child in root.find("dynamic")] == [f"{kind}{n}" for kind in ("input", "value") for n in range(1, 5)], "dynamic")
    check(len(root.find("transitions")) == 4 and len(root.find("overlays")) == 8, "transitions and overlays")
    # What a role may not open at the desk, it does not get here either.
    texts = [[field.get("name") for field in who.iter("text")] for who in (root, state())]
    check(texts == [[], ["Name.Text", "Crawl.Text"]], "title fields of a viewer and an operator", texts)
    line = Line()
    line.say("XML")
    head = line.line()
    size = int(re.fullmatch(rb"XML (\d+)\r\n", head)[1])
    body = line.take(size)
    check(body.endswith(b"</vmix>\r\n"), "XML over TCP", body[-60:])
    check([child.tag for child in ET.fromstring(body)] == own, "the same document over TCP")
    line.silent()
    print(f"PASS state document: {len(own)} parts in the order of vMix 29, {len(root.find('inputs'))} inputs, the same over HTTP and TCP")


def names():
    before = ET.tostring(state().find("inputs"))
    refused, unsupported = 0, 0
    for name in NAMES:
        status, body = call(name, "probe-viewer", Input="1", Value="1")
        check(status == 500 and body.startswith(b"Error: ") and b"unknown function" not in body, f"{name} for a viewer", status, body)
        if b"forbidden" in body or b"not authorized" in body:
            refused += 1
        else:
            unsupported += 1
    check(ET.tostring(state().find("inputs")) == before, "a viewer changed the inputs")
    status, body = call("NoSuchFunction")
    check((status, body) == (500, b"Error: unknown function: NoSuchFunction"), "unknown function", status, body)
    print(f"PASS names: all {len(NAMES)} documented functions are known, a viewer changes nothing ({refused} refused by role, {unsupported} otherwise)")


def transcript():
    line = Line()
    line.ask("VERSION", HELLO)
    line.ask("TALLY", b"TALLY OK 12000000000\r\n")
    line.ask("SUBSCRIBE TALLY", b"SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 12000000000\r\n")
    line.ask("SUBSCRIBE ACTS", b"SUBSCRIBE OK ACTS Subscribed\r\n")
    line.ask("XMLTEXT vmix/active", b"XMLTEXT OK 1\r\n")
    line.ask("XMLTEXT vmix/inputs/input[1]/@title", b"XMLTEXT OK Camera 1\r\n")
    line.ask("XMLTEXT vmix/nothing", b"XMLTEXT ER XML Entry Not Found\r\n")
    line.ask("ACTS Input 1", b"ACTS OK Input 1 1\r\n")
    line.ask("NONSENSE", b"NONSENSE ER Unknown Command\r\n")
    line.ask("FUNCTION NoSuchFunction", b"FUNCTION ER unknown function: NoSuchFunction\r\n")
    line.silent()
    line.say("FUNCTION PreviewInput Input=5")
    check(set(line.line() for _ in range(4)) == {b"FUNCTION OK Completed\r\n", b"TALLY OK 10002000000\r\n", b"ACTS OK InputPreview 2 0\r\n",
          b"ACTS OK InputPreview 5 1\r\n"}, "preview of input 5")
    line.silent()
    line.ask("UNSUBSCRIBE ACTS", b"UNSUBSCRIBE OK ACTS Unsubscribed\r\n")
    line.ask("UNSUBSCRIBE TALLY", b"UNSUBSCRIBE OK TALLY Unsubscribed\r\n")
    check(call("PreviewInput", Input="2") == (200, b"OK"), "HTTP PreviewInput")
    line.silent()
    line.ask("QUIT", b"QUIT OK Bye\r\n")
    check(line.sock.recv(10) == b"", "closed after QUIT")
    print("PASS transcript: 14 TCP requests answered with the exact bytes, subscriptions start, follow and stop")


def functions():
    """Each through one transport, seen in the document and by a subscriber."""
    watch = Line()
    watch.ask("SUBSCRIBE ACTS", b"SUBSCRIBE OK ACTS Subscribed\r\n")

    def after(path, wanted, function, token="probe-operator", **parameters):
        status, body = call(function, token, **parameters)
        check(status == 200, function, status, body)
        for _ in range(100):
            root = state()
            found = path(root)
            if found == wanted:
                return
            time.sleep(0.03)
        check(False, function, found, wanted)

    item = lambda number: (lambda root: root.find(f"inputs/input[@number='{number}']"))
    after(lambda r: r.findtext("overlays/overlay[@number='3']"), "2", "OverlayInput3In", Input="Camera 2")
    watch.until(b"ACTS OK Overlay3 2 1\r\n")
    after(lambda r: r.findtext("overlays/overlay[@number='3']"), "", "OverlayInput3Off")
    watch.until(b"ACTS OK Overlay3 2 0\r\n")
    after(lambda r: item(1)(r).get("muted"), "True", "AudioOff", Input="1")
    watch.until(b"ACTS OK InputAudio 1 0\r\n")
    after(lambda r: item(1)(r).get("muted"), "False", "AudioOn", Input="1")
    after(lambda r: item(6)(r).findtext("text[@name='Name.Text']"), "Zoë & <co>", "SetText", "probe-graphics", Input="Lower third", SelectedName="Name.Text", Value="Zoë & <co>")
    after(lambda r: item(3)(r).get("state"), "Running", "Play", Input="3")
    watch.until(b"ACTS OK InputPlaying 3 1\r\n")
    after(lambda r: item(3)(r).get("state"), "Paused", "Pause", Input="3")
    after(lambda r: r.findtext("mix[@number='2']/active"), "2", "ActiveInput", Input="2", Mix="1")
    after(lambda r: r.findtext("mix[@number='2']/active"), "1", "ActiveInput", Input="1", Mix="1")
    after(lambda r: r.findtext("dynamic/value2"), "a&b", "SetDynamicValue2", Value="a&b")
    after(lambda r: r.findtext("recording"), "True", "StartRecording")
    watch.until(b"ACTS OK Recording 1\r\n")
    after(lambda r: r.findtext("recording"), "False", "StopRecording")
    after(lambda r: r.findtext("fadeToBlack"), "True", "FadeToBlack")
    after(lambda r: r.findtext("fadeToBlack"), "False", "FadeToBlack")
    print("PASS functions: overlay, audio, title, playback, mix, value, recording and black change the document and reach subscribers")


def follow(deck, watchers, cuts, before, after):
    """Cuts from `deck`, to and fro between the two tallies. Every subscriber gets
    every change once; `deck` may be one of them, and then gets its answer once as
    well, before the tally or after it. Milliseconds until the first of them had
    the tally, and until all had."""
    poll = selectors.DefaultSelector()
    for watcher in watchers:
        poll.register(watcher.sock, selectors.EVENT_READ, watcher)
    first, last = [], []
    for n in range(cuts):
        # Off the beat of the server.
        time.sleep(0.004 + n % 7 * 0.0013)
        tally = after if n % 2 == 0 else before
        owed, start, reached = {watcher: [tally] for watcher in watchers}, time.perf_counter(), 0.0
        if deck in owed:
            owed[deck].append(DONE)
        deck.say("FUNCTION Cut")
        while owed:
            ready = poll.select(5)
            check(ready, f"tally or answer after cut {n + 1}", list(owed.values()))
            now = time.perf_counter()
            for key, _ in ready:
                got = key.data.sock.recv(4096)
                check(got, f"a connection closed at cut {n + 1}")
                key.data.held += got
                while b"\r\n" in key.data.held:
                    line = key.data.line()
                    check(line in owed.get(key.data, ()), f"a line after cut {n + 1}", line, owed.get(key.data))
                    owed[key.data].remove(line)
                    if not owed[key.data]:
                        del owed[key.data]
                    if line == tally:
                        reached = now
                        if key.data is watchers[0]:
                            first.append((now - start) * 1000)
        last.append((reached - start) * 1000)
        if deck not in watchers:
            deck.expect(DONE)
    for watcher in watchers:
        watcher.silent(0.01)
    return first, last


def show(times):
    return f"median {statistics.median(times):.1f} ms, worst {max(times):.1f} ms"


def subscribers():
    """The most clients there may be: 31 watch while one more switches."""
    time.sleep(0.2)
    deck, watchers = Line(), [Line() for _ in range(31)]
    extra = Line(greet=False)
    extra.silent()
    for watcher in watchers:
        watcher.ask("SUBSCRIBE TALLY", b"SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 12000000000\r\n")
    first, last = follow(deck, watchers, CUTS, b"TALLY OK 12000000000\r\n", b"TALLY OK 21000000000\r\n")
    print(f"PASS subscribers: {CUTS} cuts, 31 watching clients each got every change once, client 33 waited")
    print(f"LATENCY cut to tally, one client: {show(first)}; until all 31 had it: {show(last)}")
    deck.sock.close()
    extra.ask("TALLY", HELLO + b"TALLY OK 12000000000\r\n")
    print("PASS full listener: client 33 heard nothing, and was served once a place was free")
    for line in [extra, *watchers]:
        line.sock.close()


def slow():
    """A client that asks and never reads is dropped, and disturbs nobody."""
    time.sleep(0.2)
    stuck, quick, deck = Line(buffer=4096), Line(), Line()
    quick.ask("SUBSCRIBE TALLY", b"SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 12000000000\r\n")
    stuck.sock.settimeout(0.2)
    start, gone, cuts, worst = time.monotonic(), None, 0, 0.0
    while time.monotonic() - start < 40 and gone is None:
        try:
            stuck.sock.sendall(b"XML\r\n" * 20)
        except TimeoutError:
            pass
        except (ConnectionResetError, BrokenPipeError):
            gone = time.monotonic() - start
        began = time.perf_counter()
        deck.ask("FUNCTION Cut", b"FUNCTION OK Completed\r\n")
        cuts += 1
        quick.expect(b"TALLY OK 21000000000\r\n" if cuts % 2 else b"TALLY OK 12000000000\r\n")
        worst = max(worst, (time.perf_counter() - began) * 1000)
        time.sleep(0.05)
    check(gone is not None, "a client that never reads is dropped")
    if cuts % 2:
        deck.ask("FUNCTION Cut", b"FUNCTION OK Completed\r\n")
    print(f"PASS slow client: dropped after {gone:.1f} s, meanwhile {cuts} cuts reached another client, the slowest in {worst:.1f} ms")


def fade():
    line = Line()
    line.ask("SUBSCRIBE TALLY", b"SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 12000000000\r\n")
    began = time.perf_counter()
    seen, arrived = line.told("FUNCTION Fade Duration=500", b"TALLY OK 21000000000\r\n")
    took = (arrived - began) * 1000
    check(seen[0] == b"TALLY OK 11000000000\r\n" and 400 < took < 700, "tally through a fade", seen, took)
    seen, _ = line.told("FUNCTION Cut", b"TALLY OK 12000000000\r\n")
    check(len(seen) == 1, "tally after a cut", seen)
    print(f"PASS fade: both cameras on air during a 500 ms fade, one after {took:.0f} ms")


if __name__ == "__main__":
    HTTP, TCP, NAMES = int(sys.argv[1]), int(sys.argv[2]), open(sys.argv[3]).read().split()
    for step in (document, names, transcript, fade, functions, subscribers, slow):
        step()
