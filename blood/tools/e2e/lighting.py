"""Independent ArtDmx and E1.31 sender and receiver. Never use a physical interface."""
import http.client
import json
import os
import random
import select
import socket
import struct
import subprocess
import threading
import time
from contextlib import ExitStack
from pathlib import Path

import daemon_log

LOCAL = "127.0.0.1"
CID = bytes(range(16))
BLACK = b"\0" * 4
RGB = b"\x30\x60\x90"
PACK = struct.pack
FADERS = ["strip.1", "strip.2", "strip.3", "strip.4", "master", "aux.1"]


def art(universe, sequence, slots):
    return (b"Art-Net\0\0P\0\x0e" + PACK("<BBH", sequence, 0, universe - 1)
            + PACK(">H", len(slots)) + slots)


def sacn(universe, sequence, slots, cid=CID, priority=100, name=b"FreeMix"):
    dmp = PACK(">HBBHHHB", 0x7000 + 11 + len(slots), 2, 0xa1, 0, 1, 1 + len(slots), 0) + slots
    frame = PACK(">HI64sBHBBH", 0x7000 + 77 + len(dmp), 2, name, priority, 0, sequence, 0, universe) + dmp
    return PACK(">HH12sHI16s", 16, 0, b"ASC-E1.17", 0x7000 + 22 + len(frame), 4, cid) + frame


def prepare(cli, bundle):
    subprocess.run([cli, "new", bundle], check=True, stdout=subprocess.DEVNULL)
    path = bundle / "project.json"
    doc = json.loads(path.read_text())
    project = doc["project"]
    project["settings"]["video"]["dims"] = dict(width=320, height=180)
    row = next(r for r in project["inputs"] if r["id"]["value"] == 1)
    color = dict(zip(("red", "green", "blue", "alpha"), (*RGB, 255)))
    row["kind"] = {"Simulated": dict(video={"Solid": color}, audio="Silence", video_format={})}
    path.write_text(json.dumps(doc))


def query(cli, *args):
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=os.environ["FREEMIX_OPERATOR_TOKEN"])
    return json.loads(subprocess.check_output([cli, *args], env=env, timeout=5))


def master(cli):
    return query(cli, "agent", "call", "mixer.get", "{}", "--control", os.environ["CONTROL"])["master"]


def person(cli, gain):
    """Somebody else sets the Master fader, with a command of their own."""
    show = query(cli, "agent", "call", "show.get", "{}", "--control", os.environ["CONTROL"])
    args = dict(gain_millidb=gain, project=show["project"], log=show["log"], revision=show["revision"], retryKey="person-%d" % time.time_ns())
    query(cli, "agent", "call", "mixer.master_gain", json.dumps(args), "--control", os.environ["CONTROL"],
          "--project", show["project"], "--grant", "audio")


def settles(read, wanted, seconds=5):
    """What `read` gives as soon as it is `wanted`, or the last answer after so many seconds."""
    until = time.monotonic() + seconds
    while True:
        try:
            now = read()
        except (subprocess.SubprocessError, OSError) as fault:
            now = fault
        if now == wanted or time.monotonic() >= until:
            return now
        time.sleep(0.05)


def spent(daemon, seconds=5):
    """Processor time of the daemon's own process, in ms for each second of the clock."""
    def ticks():
        fields = Path("/proc/%d/stat" % daemon.pid).read_text().rsplit(")", 1)[1].split()
        return int(fields[11]) + int(fields[12])
    began, first = time.monotonic(), ticks()
    time.sleep(seconds)
    return (ticks() - first) * 1000 / os.sysconf("SC_CLK_TCK") / (time.monotonic() - began)


class Held(threading.Thread):
    """A desk that repeats where its fader stands, 20 times a second, as desks do."""

    def __init__(self, socket, target, sequence):
        super().__init__(daemon=True)
        self.socket, self.target, self.sequence, self.gain, self.ended = socket, target, sequence, 0, threading.Event()

    def run(self):
        while not self.ended.wait(0.05):
            self.sequence = (self.sequence + 1) % 256
            self.socket.sendto(sacn(42, self.sequence, PACK(">BH", 0, self.gain), bytes([1]) * 16, 100, b"Test console"), self.target)


def missed(cli):
    rows = query(cli, "remote", os.environ["CONTROL"], "stats", "--json")["rows"]
    counters = {r["metric"]: r.get("value") for r in rows}
    return counters["show.late"], counters["show.skipped"]


def endpoint(s):
    return "%s:%d" % s.getsockname()


def local_socket(stack):
    s = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
    s.bind((LOCAL, 0))
    return s


def grant(art_peer, sacn_peer, art_bind, sacn_bind):
    region = dict(x=8, y=8, width=4, height=4)
    learn = dict(channel=dict(learn=True), target="mute.master")
    gate = dict(channel=dict(coarse=1), target="blackout")
    fader = dict(channel=dict(coarse=2, fine=3), target="gain.master")
    return dict(version=1, rate=20, picture="input:1", ports=[
        dict(protocol="ArtNet", bind=endpoint(art_bind), peer=endpoint(art_peer),
             receive=[dict(universe=20, controls=[learn])],
             send=[dict(universe=21, slots=4, pixels=[dict(slot=2, rect=region, order="Rgb")])]),
        dict(protocol="Sacn", bind=endpoint(sacn_bind), peer=endpoint(sacn_peer), cid=list(CID),
             receive=[dict(universe=42, controls=[gate, fader])],
             send=[dict(universe=43, slots=4, pixels=[dict(slot=1, rect=region, order="Grb")])]),
    ])


def serve(stack, root, work, bundle, doc):
    """The daemon with `doc` as its lighting file."""
    path = work / "home" / "lighting.json"
    path.write_text(json.dumps(doc))
    output = stack.enter_context((work / "daemon.log").open("w"))
    return subprocess.Popen([root / "freemixd", "serve", bundle, "--native-media", "--lighting", path,
                             "--port", os.environ["HTTP_PORT"], "--control-listen", os.environ["CONTROL"]],
                            stdin=subprocess.DEVNULL, stdout=output, stderr=output, env=dict(os.environ, HOME=str(work / "home")))


def stop(daemon):
    daemon.terminate()
    try:
        daemon.wait(timeout=8)
    except subprocess.TimeoutExpired:
        daemon.kill()
        daemon.wait()
        raise


def levels(cli):
    """The gain and mute of every fader of FADERS, as the mixer has them."""
    now = query(cli, "agent", "call", "mixer.get", "{}", "--control", os.environ["CONTROL"])
    rows = {"strip." + r["input"]: r for r in now["strips"]}
    rows.update(master=now["master"])
    rows["aux.1"] = next(r for r in now["aux"] if r["aux"] == "A")
    return [(rows[name]["gain_millidb"], rows[name]["muted"]) for name in FADERS]


def wanted(slots):
    return [(round(-60000 + slots[i] * 60000 / 255), slots[i + 6] > 127) for i in range(6)]


class Editor(threading.Thread):
    """A web client that changes the preview all the time. Its presses name no revision, so that the
    desk's own changes refuse none of them. It is there to change the show: a press without an answer is
    made again, so this says nothing of presses that are lost."""

    def __init__(self):
        super().__init__(daemon=True)
        self.ended, self.edits, self.repeats, self.fault = threading.Event(), 0, 0, None

    def run(self):
        link = http.client.HTTPConnection(LOCAL, int(os.environ["HTTP_PORT"]), timeout=20)
        head = {"Authorization": "Bearer " + os.environ["FREEMIX_OPERATOR_TOKEN"], "Content-Type": "application/json"}
        heard = time.monotonic()
        while not self.ended.wait(0.02):
            body = dict(input=2 + self.edits % 2, idempotency_key="ride-%d" % self.edits)
            try:
                link.request("POST", "/api/switch/preview", json.dumps(body), head)
                reply = link.getresponse()
                said = reply.read()
            except Exception as error:
                self.fault = repr(error)
                return
            # Not confirmed yet, because the disk is slow: the same press again, by the same key.
            if reply.status == 503 and time.monotonic() - heard < 10:
                self.repeats += 1
                continue
            if reply.status != 200:
                self.fault = (reply.status, said[-300:])
                return
            self.edits += 1
            heard = time.monotonic()


def ride():
    """Six faders and their mutes move together while somebody else works in the show, and a picture of
    its own feeds the pixel output. Nothing here waits for the daemon between two packets."""
    root, work = (Path(os.environ[key]) for key in ("FM_BIN", "FM_WORK"))
    cli, bundle = root / "freemix-cli", work / "ride.freemix"
    subprocess.run([cli, "new", bundle], check=True, stdout=subprocess.DEVNULL)
    saved = bundle / "project.json"
    doc = json.loads(saved.read_text())
    doc["project"]["settings"]["video"]["dims"] = dict(width=320, height=180)
    saved.write_text(json.dumps(doc))
    hands = random.Random(8)
    with ExitStack() as stack:
        desk, bound = local_socket(stack), local_socket(stack)
        target = bound.getsockname()
        controls = [dict(channel=dict(coarse=i + 1), target="gain." + name) for i, name in enumerate(FADERS)]
        controls += [dict(channel=dict(coarse=i + 7), target="mute." + name) for i, name in enumerate(FADERS)]
        # The first row of a generated picture holds the number of its frame, one bit in the red of each pixel.
        bits = [dict(slot=1 + 3 * i, rect=dict(x=i, y=0, width=1, height=1), order="Rgb") for i in range(16)]
        lights = dict(version=1, rate=25, picture="input:4", ports=[
            dict(protocol="Sacn", bind=endpoint(bound), peer=endpoint(desk), cid=list(CID),
                 receive=[dict(universe=42, controls=controls)], send=[dict(universe=43, slots=48, pixels=bits)])])
        bound.close()
        daemon = serve(stack, root, work, bundle, lights)
        editor = Editor()
        frames = []

        def drain():
            while select.select([desk], [], [], 0)[0]:
                raw = desk.recv(2048)
                assert raw == sacn(43, raw[111], raw[-48:]), raw.hex()
                bit = [raw[-48 + 3 * i] > 127 for i in range(16)]
                # Black before the first picture.
                if any(raw[-48:]):
                    frames.append((time.monotonic(), sum(on << i for i, on in enumerate(bit))))

        sequence = 0

        def packet(slots):
            nonlocal sequence
            sequence = (sequence + 1) % 256
            # Not the granted CID: the daemon takes that for its own output and ignores it.
            desk.sendto(sacn(42, sequence, bytes(slots), bytes([1]) * 16, name=b"Test console"), target)
            drain()
            time.sleep(0.025)

        try:
            until = time.monotonic() + 20
            while not frames:
                assert daemon.poll() is None and time.monotonic() < until, "no picture"
                packet([128] * 6 + [0] * 6)
            for _ in range(20):
                packet([128] * 6 + [0] * 6)
            editor.start()
            now = [128] * 6 + [0] * 6
            lost, moves = [], 0
            for n in range(8):
                speeds = [hands.choice((-7, -5, -3, 3, 5, 7)) for _ in FADERS]
                for _ in range(hands.randrange(40, 60)):
                    for i in range(6):
                        now[i] += speeds[i]
                        if not 1 <= now[i] <= 255:
                            speeds[i] = -speeds[i]
                            now[i] += 2 * speeds[i]
                        moves += 1
                    packet(now)
                # The hands stop, and a cue sets every mute in the same packet.
                now[6:] = [255] * 6 if n == 0 else [hands.choice((0, 255)) for _ in FADERS]
                packet(now)
                until = time.monotonic() + 4
                while levels(cli) != wanted(now) and time.monotonic() < until:
                    packet(now)
                for name, got, sent in zip(FADERS, levels(cli), wanted(now)):
                    if got != sent:
                        lost.append("ride %d: %s is at %s and the desk at %s" % (n + 1, name, got, sent))
            editor.ended.set()
            editor.join(timeout=30)
            assert editor.fault is None and editor.edits > 200, (editor.edits, editor.fault)
            for line in lost:
                print(line)
            print("%d positions of %d faders in 8 rides, %d presses by another client, %d of them made again after no answer" % (moves, len(FADERS), editor.edits, editor.repeats))
            # Measured by the show's own clock, so that a busy machine cannot spoil it.
            frames.clear()
            until = time.monotonic() + 5
            while time.monotonic() < until:
                packet(now)
            seen = [n for _, n in frames]
            distinct = [n for i, n in enumerate(seen) if i == 0 or n != seen[i - 1]]
            assert distinct == sorted(distinct), distinct
            pictures = (len(distinct) - 1) * 30 / (distinct[-1] - distinct[0])
            sent = (len(seen) - 1) / (frames[-1][0] - frames[0][0])
            print("%.1f pictures sampled for each second of the show, in %.1f packets a second" % (pictures, sent))
            assert sent <= 26, sent
            assert not lost, "%d of %d final positions are not those of the desk" % (len(lost), 8 * len(FADERS))
            print("PASS the last value of every fader and mute reaches the mixer while another client works in the show (its own presses are not judged)")
            assert pictures >= 20, pictures
            print("PASS the pixel output samples a 30 fps show at close to its granted 25 pictures a second")
        finally:
            editor.ended.set()
            stop(daemon)
        assert daemon.returncode == 0, daemon.returncode


def run():
    root, work = (Path(os.environ[key]) for key in ("FM_BIN", "FM_WORK"))
    cli, bundle, log = root / "freemix-cli", work / "show.freemix", work / "daemon.log"
    home = work / "home"
    home.mkdir(mode=0o700)
    prepare(cli, bundle)
    with ExitStack() as stack:
        a, s, other, a_bind, s_bind = [local_socket(stack) for _ in range(5)]
        targets = {a: a_bind.getsockname(), s: s_bind.getsockname()}
        doc = grant(a, s, a_bind, s_bind)
        a_bind.close()
        s_bind.close()
        daemon = serve(stack, root, work, bundle, doc)
        desk = None

        def read(peer):
            raw, sender = peer.recvfrom(2048)
            assert sender == targets[peer], sender
            slots = raw[-4:]
            if peer is a:
                assert raw == art(21, raw[12], slots) and raw[12] > 0, raw.hex()
                assert slots in (BLACK, b"\0" + RGB), slots
            else:
                assert raw == sacn(43, raw[111], slots), raw.hex()
                assert slots in (BLACK, bytes((RGB[1], RGB[0], RGB[2], 0))), slots
            return slots != BLACK

        def expect(on, timeout=2, strict=False):
            until = time.monotonic() + timeout
            counts = {a: 0, s: 0}
            while min(counts.values()) < 3:
                if daemon.poll() is not None or time.monotonic() >= until:
                    raise AssertionError(f"missing {'picture' if on else 'blackout'} on both ports")
                for peer in select.select([a, s], [], [], 0.1)[0]:
                    matches = read(peer) == on
                    if strict:
                        assert matches, "unexpected output without a live gate"
                    counts[peer] = counts[peer] + 1 if matches else 0

        def empty():
            while waiting := select.select([a, s], [], [], 0)[0]:
                for peer in waiting:
                    peer.recv(2048)

        def console(seq, gate=0, gain=0, cid=1, priority=100):
            return sacn(42, seq, PACK(">BH", gate, gain), bytes([cid]) * 16, priority, b"Test console")

        try:
            expect(False, 10, strict=True)
            before = missed(cli)
            other.sendto(console(1), targets[s])
            for _ in range(100):
                s.sendto(console(1)[:-1], targets[s])
            s.sendto(sacn(41, 1, b"\0\0\0"), targets[s])
            time.sleep(0.2)
            expect(False, strict=True)
            after = missed(cli)
            assert before == after, (before, after)
            print("PASS ungranted sender, wrong universe and truncated traffic leave both outputs dark with no late or skipped frames")
            s.sendto(console(1), targets[s])
            a.sendto(art(20, 1, b"\0\0"), targets[a])
            expect(True)
            # A control learns only after a still second. Without a repeated level the gate would shut meanwhile.
            time.sleep(0.75)
            s.sendto(console(2), targets[s])
            assert settles(lambda: "control 1 is ready to learn" in log.read_text(), True, 2) is True, log.read_text()[-2000:]
            s.sendto(console(3), targets[s])
            a.sendto(art(20, 2, b"\0\xff"), targets[a])
            assert settles(lambda: "learned channel 2" in log.read_text(), True) is True, log.read_text()[-2000:]
            empty()
            expect(True)
            assert not master(cli)["muted"]
            a.sendto(art(20, 3, b"\0\0"), targets[a])
            expect(True)
            a.sendto(art(20, 4, b"\0\xff"), targets[a])
            expect(True)
            assert master(cli)["muted"]
            s.sendto(console(4, gain=32768), targets[s])
            expect(True)
            assert master(cli)["gain_millidb"] == -30000
            print("PASS learned ArtDmx mute and 16-bit sACN level reach the mixer through the running daemon")
            s.sendto(console(1, gate=255, cid=2, priority=120), targets[s])
            expect(False)
            s.sendto(console(5), targets[s])
            until = time.monotonic() + 0.5
            counts = {a: 0, s: 0}
            while time.monotonic() < until:
                for peer in select.select([a, s], [], [], 0.02)[0]:
                    assert not read(peer)
                    counts[peer] += 1
            assert all(3 <= n <= 12 for n in counts.values()), list(counts.values())
            s.sendto(console(6), targets[s])
            expect(True, 3)
            expect(False, 3)
            s.sendto(console(7), targets[s])
            expect(True)
            print("PASS both packet formats, bounded rate, sACN priority, failover, loss blackout and recovery")
            gain = lambda: master(cli)["gain_millidb"]
            desk = Held(s, targets[s], 7)
            desk.start()
            for turn in range(4):
                # The desk moves last, and then the person. Whoever does not move takes nothing back.
                person(cli, -12000 - turn)
                assert settles(gain, -12000 - turn) == -12000 - turn, (turn, gain())
                desk.gain = 16384 if turn % 2 == 0 else 32768
                moved = -45000 if turn % 2 == 0 else -30000
                assert settles(gain, moved) == moved, (turn, gain())
                person(cli, -6000 - turn)
                time.sleep(0.5)
                assert gain() == -6000 - turn, (turn, gain())
            print("PASS a desk and another client on one fader: whoever moves it last has it, and a desk at rest takes nothing back")
            with_pictures = spent(daemon)
        finally:
            if desk is not None:
                desk.ended.set()
                desk.join()
            # Nobody has read for some seconds. A full buffer would drop the last packets, and those are judged below.
            empty()
            stop(daemon)
        assert daemon.returncode == 0, daemon.returncode
        for peer in (a, s):
            last = None
            while select.select([peer], [], [], 0.05)[0]:
                last = read(peer)
            assert last is False, "expected final blackout on shutdown"
        print("PASS last datagram on each granted output is blackout")

        # The channel that the first run learned is in the file, and nothing else has changed there.
        said, saved = log.read_text(), json.loads((home / "lighting.json").read_text())
        assert "channel 2 is saved in the lighting file" in said, said[-2000:]
        doc["ports"][0]["receive"][0]["controls"][0]["channel"] = dict(coarse=2)
        assert saved == doc, saved
        # The second run takes the file as it was saved, but for the pictures: the difference is what they cost.
        del saved["picture"], saved["ports"][1]["cid"]
        for port in saved["ports"]:
            del port["send"]
        daemon = serve(stack, root, work, bundle, saved)
        desk = Held(s, targets[s], desk.sequence)
        try:
            muted = lambda: master(cli)["muted"]
            assert settles(lambda: type(muted()), bool, 20) is bool, log.read_text()[-2000:]
            desk.start()
            sequence = 0
            for slots, on in ((b"\0\xff", None), (b"\0\0", False), (b"\0\xff", True)):
                # One packet more: the first of a new source moves nothing.
                for _ in range(2):
                    sequence += 1
                    a.sendto(art(20, sequence, slots), targets[a])
                    time.sleep(0.1)
                if on is not None:
                    assert settles(muted, on) is on, (slots, muted())
            assert "learned channel" not in log.read_text()
            print("PASS the learned channel is saved in the lighting file and works after a restart without learning")
            without = spent(daemon)
            print("two pixel outputs of 16 pixels at 20 Hz, sampled from one input: %.0f ms of processor time a second, %.0f with them and %.0f without"
                  % (with_pictures - without, with_pictures, without))
        finally:
            desk.ended.set()
            if desk.ident is not None:
                desk.join()
            stop(daemon)
        assert daemon.returncode == 0, daemon.returncode


if __name__ == "__main__":
    run()
    ride()
