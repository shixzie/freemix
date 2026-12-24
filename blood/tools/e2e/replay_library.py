"""The cases of replay_library.sh: a library far past what one status lists, made and read over the control protocol."""
import json, os, re, signal, socket, sys, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

EVENTS = int(os.environ.get("FM_LIBRARY_EVENTS", "10000"))
BINS = 40
BIN, WORK, check = rx.BIN, rx.WORK, rx.check


class Link:
    """A control session that says exactly what it is told to."""

    def __init__(self, d):
        self.s = socket.create_connection(("127.0.0.1", d.control), 20)
        self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.f = self.s.makefile("rb")
        version = rx_version()
        self.version, self.n, self.others = version, 0, 0
        self.s.sendall(b"Bearer " + rx.TOKEN.encode() + b"\n")
        self.say("Handshake", {"protocol": version, "build": "e2e", "client_type": "Cli", "desired_role": "Admin", "resume_cursor": None})
        while "Snapshot" not in self.line()[:60]:
            pass

    def say(self, kind, body):
        self.s.sendall((json.dumps({"Client": {"0": {kind: {"0": body}}}}, separators=(",", ":")) + "\n").encode())

    def line(self):
        t = self.f.readline().decode()
        if not t:
            raise SystemExit("the daemon closed the control session")
        if "Heartbeat" in t[:60]:
            b = json.loads(t)["Server"]["0"]["Heartbeat"]["0"]
            self.say("HeartbeatAcknowledgement", {"server": b["server"], "heartbeat_sequence": b["sequence"], "received_at_ms": 0})
        return t

    def do(self, payload):
        """Seconds until the result, and the result."""
        self.n += 1
        name = "lib-%d-%d" % (os.getpid(), id(self) % 100000 * 100000 + self.n)
        at = time.monotonic()
        seen = []
        self.say("Command", {"protocol": self.version, "id": name, "idempotency_key": name, "expected_revision": None, "deadline_ms": None, "payload": payload})
        while True:
            t = self.line()
            if "AudioMeters" not in t[:60] and "Heartbeat" not in t[:60]:
                seen.append(t[:600])
            if time.monotonic() - at > 20:
                raise SystemExit(f"no result for {json.dumps(payload)[:200]}; since then came: " + "\n".join(seen[:4]))
            if '"Error"' in t[:60]:
                raise SystemExit(f"refused {json.dumps(payload)[:300]}: {t[:400]}")
            if t.startswith('{"kind":"command_result"') and name in t:
                return time.monotonic() - at, json.loads(t)["result"]

    def ask(self, kind, answer, page):
        self.n += 1
        name = "ask-%d" % self.n
        time.sleep(0.012)  # The daemon takes 100 requests a second.
        at = time.monotonic()
        self.say(kind, {"request_id": name, "page": page})
        while True:
            t = self.line()
            if time.monotonic() - at > 20:
                raise SystemExit(f"no {answer} came; the last line was {t[:300]}")
            if answer in t[:60] and name in t[:4000]:
                return time.monotonic() - at, len(t), json.loads(t)["Server"]["0"][answer]["0"]
            if '"Error"' in t[:60]:
                raise SystemExit("refused: " + t[:300])

    def events(self, **page):
        return self.ask("ReplayStatusRequest", "ReplayStatus", dict({"after": 0, "limit": 64, "bins_after": 4294967295}, **page))


def rx_version():
    text = open("pkgs/protocol/version.blood").read()
    return {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text)[1]) for k in ("major", "minor")}


def ms(v, p):
    v = sorted(v)
    return v[min(len(v) - 1, int(len(v) * p))] * 1000


def resident(pid):
    return int(next(l for l in open(f"/proc/{pid}/status") if l.startswith("VmRSS")).split()[1]) // 1024


def every(link, **more):
    out, after, took, sizes = [], 0, [], []
    while True:
        t, size, s = link.events(after=after, **more)
        took.append(t)
        sizes.append(size)
        out += s["events"]
        after = s["library"].get("next_event")
        if after is None:
            return out, took, sizes


def main():
    os.makedirs(f"{WORK}/music", exist_ok=True)
    mtx = server(WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    d = None
    try:
        d = rx.Daemon("library")
        link = Link(d)
        settings = link.events()[2]["settings"]
        settings.update(sources=[101], retention_seconds=600)
        _, r = link.do({"Replay": {"operation": {"Configure": {"settings": settings}}}})
        if "Accepted" not in r:
            raise SystemExit("replay takes no source: " + str(r))
        end = time.time() + 40
        while "Accepted" not in (r := link.do({"Replay": {"operation": {"CaptureLast": {"seconds": 5}}}})[1]):
            if time.time() > end:
                raise SystemExit("no event could be captured: " + str(r) + open(d.log).read()[-1500:])
            time.sleep(0.5)
        for n in range(BINS):
            _, r = link.do({"Replay": {"operation": {"Library": {"change": {"AddBin": {"name": f"Bin {n + 1}"}}}}}})
            if "Accepted" not in r:
                raise SystemExit("no bin: " + str(r))
        base = resident(d.p.pid)
        took, refused = [], []
        began = time.time()
        while len(took) < EVENTS - 1:
            t, r = link.do({"Replay": {"operation": {"CaptureLast": {"seconds": 5}}}})
            if "Accepted" in r:
                took.append(t)
                if len(took) % 1000 == 0 or len(took) == 100:
                    print(f"  {len(took)}: last hundred p50 {ms(took[-100:], .5):.2f} p99 {ms(took[-100:], .99):.2f} ms", flush=True)
            else:
                refused.append(r)
                if len(refused) > 20:
                    raise SystemExit("captures are refused: " + str(refused[-1]) + f" after {len(took)}")
        n = max(1, len(took) // 10)
        first, last = took[n // 2:n // 2 + n], took[-n:]
        print(f"  {len(took)} events in {time.time() - began:.0f} s, each waiting for the one before; the first hundred p50 {ms(took[:100], .5):.2f} ms, "
              f"from {n // 2} on p50 {ms(first, .5):.2f} p99 {ms(first, .99):.2f} ms, the last {n} p50 {ms(last, .5):.2f} p99 {ms(last, .99):.2f} ms")
        check("adding an event takes as long in the full library as in one of a twentieth", ms(last, .5) < ms(first, .5) * 1.25 and ms(last, .99) < 250, f"p50 {ms(first, .5):.2f} -> {ms(last, .5):.2f} ms")
        grown = resident(d.p.pid) - base
        print(f"  the daemon grew by {grown} MiB for {EVENTS} events, {grown * 1024 / EVENTS:.1f} KiB each")
        events, pages, sizes = every(link)
        ids = [e["id"] for e in events]
        check("all events come page by page, in order and once", len(ids) == EVENTS and ids == sorted(set(ids)), f"{len(ids)} in {len(pages)} pages")
        check("a page is there within 50 ms", ms(pages, .99) < 50 and max(sizes) <= 65536, f"p50 {ms(pages, .5):.2f} p99 {ms(pages, .99):.2f} worst {max(pages) * 1000:.2f} ms, largest {max(sizes)} bytes")
        for b in range(0, 200, 20):
            t, r = link.do({"Replay": {"operation": {"Library": {"change": {"Place": {"bin": b // 20 % BINS + 1, "from": None, "events": ids[b * 40:b * 40 + 20], "reels": []}}}}}})
            if "Accepted" not in r:
                check("events go into bins", False, r)
        found, looks, _ = every(link, filter={"bin": 3})
        check("a filter over all of them finds the few in one bin", [e["id"] for e in found] == ids[1600:1620], f"{len(found)} in {len(looks)} looks, worst {max(looks) * 1000:.1f} ms")
        gone = ids[EVENTS // 2]
        link.do({"Replay": {"operation": {"DeleteEvent": {"event": gone}}}})
        now, _, _ = every(link)
        _, r = link.do({"Reel": {"operation": "Undo"}})
        back, _, _ = every(link)
        check("one deleted from the middle goes and comes back as it was", len(now) == EVENTS - 1 and [e["id"] for e in back] == ids, r)
        code, page = d.agent("replay.events", {"after": str(ids[4999 % len(ids)]), "limit": 2})
        text = json.dumps(page)
        check("an agent reads on from any event", code == 0 and str(ids[5000 % len(ids)]) in text and '"total": %d' % EVENTS in text, text[:300])
        log = [f for f in os.listdir(f"{d.dir}/store") if f.startswith("library-")]
        size = sum(os.path.getsize(f"{d.dir}/store/{f}") for f in log)
        print(f"  {log}: {size} bytes, {size / EVENTS:.0f} an event")
        # Power goes: no orderly end.
        link.s.close()
        d.p.send_signal(signal.SIGKILL)
        d.p.wait()
        at = time.time()
        d.launch()
        print(f"  after SIGKILL the daemon answered again in {time.time() - at:.1f} s")
        link = Link(d)
        again, _, _ = every(link)
        same = [(e["id"], e["name"], e["in_frame"], e["out_frame"], e.get("bins")) for e in again] == [(e["id"], e["name"], e["in_frame"], e["out_frame"], e.get("bins")) for e in back]
        check("all are there after the kill, with their bins", same, f"{len(again)} events")
        check("the daemon ends in order", d.stop() == 0)
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    if rx.FAILED:
        print("failed: " + ", ".join(rx.FAILED))
        raise SystemExit(1)


main()
