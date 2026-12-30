"""Two desks, multicast, polls and a flood, from a sender that shares no code with the daemon, and a desk that is the
Python package `sacn`. Loopback only."""
import importlib.metadata
import multiprocessing
import os
import random
import select
import socket
import struct
import sys
import time
from contextlib import ExitStack
from pathlib import Path

import daemon_log
from lighting import CID, LOCAL, art, endpoint, levels, local_socket, missed, prepare, query, sacn, serve, stop

MAIN, BACKUP, STRANGER = "127.0.0.2", "127.0.0.3", "127.0.0.9"
GATE, OPEN, SHUT = 0, 0, 255
FLOOD, SECONDS, HERTZ, BOUND = 2000, 10, 40, 0.25
PACKAGE = "1.11.0"


def somebody_elses():
    """The package `sacn` in the release we know, or None and what is there instead."""
    try:
        found = importlib.metadata.version("sacn")
        if found == PACKAGE:
            import sacn as package
            return package, found
    except ImportError:
        return None, "none"
    return None, found


def flood(target, seconds, sent):
    """FLOOD packets a second that look like a desk's, from an address that nobody granted."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        s.bind((STRANGER, 0))
        packet = sacn(target[2], 1, bytes([255] * 512), bytes([9]) * 16, 200, b"Stranger")
        start, n = time.monotonic(), 0
        while (now := time.monotonic() - start) < seconds:
            while n < now * FLOOD:
                s.sendto(packet, target[:2])
                n += 1
            time.sleep(0.002)
        sent.value = n


class Desk:
    """One console. It sends every packet from another port."""

    def __init__(self, address, cid, universe, target):
        self.address, self.cid, self.universe, self.target = address, bytes([cid]) * 16, universe, target
        self.sequence, self.priority, self.ports = 0, 100, set()

    def send(self, slots, options=0, sync=0, to=None, start=0):
        self.sequence = (self.sequence + 1) % 256
        raw = bytearray(sacn(self.universe, self.sequence, bytes(slots), self.cid, self.priority, b"Test console"))
        raw[109:111] = struct.pack(">H", sync)
        raw[112] = options
        raw[125] = start
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.bind((self.address, 0))
            self.ports.add(s.getsockname()[1])
            if to:
                s.setsockopt(socket.IPPROTO_IP, socket.IP_MULTICAST_IF, socket.inet_aton(LOCAL))
            s.sendto(raw, to or self.target)


def decibel(value):
    return round(-60000 + value * 60000 / 255)


def run():
    package, found = somebody_elses()
    root, work = (Path(os.environ[key]) for key in ("FM_BIN", "FM_WORK"))
    cli, bundle, log = root / "freemix-cli", work / "show.freemix", work / "daemon.log"
    (work / "home").mkdir(mode=0o700)
    prepare(cli, bundle)
    # Of its own, so that two runs on one machine do not meet in a group.
    universe = random.randrange(1000, 60000)
    group = ("239.255.%d.%d" % (universe >> 8, universe & 255), 5568)
    with ExitStack() as stack:
        lights, bound, polled = [local_socket(stack) for _ in range(3)]
        target, poll_port = bound.getsockname(), polled.getsockname()[1]
        controls = [dict(channel=dict(coarse=i + 1), target=name) for i, name in enumerate(
            ("blackout", "gain.master", "gain.strip.1", "mute.strip.2"))]
        region = dict(x=8, y=8, width=4, height=4)
        # `peer` is where the pixels go. An older daemon takes it for the only desk.
        doc = dict(version=1, rate=40, picture="input:1", ports=[
            dict(protocol="Sacn", bind=endpoint(bound), peer=endpoint(lights), cid=list(CID),
                 receive=[dict(universe=universe, peers=[MAIN, BACKUP], multicast=True, controls=controls)],
                 send=[dict(universe=43, slots=4, pixels=[dict(slot=1, rect=region, order="Rgb")])]),
            dict(protocol="ArtNet", bind=endpoint(polled), peer=endpoint(lights), polls="127.255.255.255",
                 receive=[dict(universe=20, peers=[MAIN], controls=[dict(channel=dict(coarse=1), target="gain.aux.1")])],
                 send=[dict(universe=21, slots=4, pixels=[dict(slot=1, rect=region, order="Rgb")])])])
        bound.close()
        polled.close()
        # On the port of the protocol, at the desks' own addresses, where an answer to a poll must come.
        ears = {}
        for address in (MAIN, BACKUP, STRANGER):
            ears[address] = stack.enter_context(socket.socket(socket.AF_INET, socket.SOCK_DGRAM))
            ears[address].bind((address, poll_port))
        main = Desk(MAIN, 1, universe, target)
        backup = Desk(BACKUP, 2, universe, target)
        stranger = Desk(STRANGER, 3, universe, target)
        daemon = serve(stack, root, work, bundle, doc)
        lit, changes = None, []

        def watch(seconds):
            """Read the pixel output for so long, and keep when it went on and off."""
            nonlocal lit
            until = time.monotonic() + seconds
            while (left := until - time.monotonic()) > 0:
                if select.select([lights], [], [], left)[0]:
                    raw = lights.recv(2048)
                    if raw.startswith(b"Art-Net"):
                        continue
                    on = any(raw[-4:])
                    if on != lit:
                        lit = on
                        changes.append((time.monotonic(), on))

        def hold(seconds, *desks):
            """Each desk repeats its levels as a real one does."""
            until = time.monotonic() + seconds
            while time.monotonic() < until:
                assert daemon.poll() is None, "the daemon ended"
                for desk, slots in desks:
                    desk.send(slots)
                watch(0.05)

        def shown():
            rows = levels(cli)
            return rows[4][0], rows[0][0], rows[1][1]

        def stats():
            rows = query(cli, "remote", os.environ["CONTROL"], "stats", "--json")["rows"]
            return {(r["metric"], r.get("subject", "")): r.get("value") for r in rows if r["metric"].startswith("lighting.")}

        def standing(rank, *desks):
            """Wait until `stats` names this desk."""
            until = time.monotonic() + 5
            while True:
                hold(0.1, *desks)
                now = stats()
                if now.get(("lighting.live_desk", "1.%d" % universe)) == rank:
                    return now
                assert time.monotonic() < until, (rank, now)

        try:
            until = time.monotonic() + 20
            while not lit:
                assert daemon.poll() is None and time.monotonic() < until, "no granted desk is heard from a changing port"
                hold(0.2, (main, [OPEN, 200, 200, 0]))
            assert len(main.ports) > 3, main.ports
            before = shown()
            hold(0.5, (main, [OPEN, 100, 200, 0]))
            assert shown() == (decibel(100), before[1], before[2]), (before, shown())
            print("PASS a granted desk is heard from any port, and only the control that it moves changes")

            # The backup desk stands at other levels, and everything it has is different.
            still = shown()
            hold(1, (main, [OPEN, 100, 200, 0]), (backup, [OPEN, 30, 30, 255]))
            standing(1, (main, [OPEN, 100, 200, 0]), (backup, [OPEN, 30, 30, 255]))
            count = len(changes)
            hold(3.5, (backup, [OPEN, 30, 30, 255]))
            standing(2, (backup, [OPEN, 30, 30, 255]))
            assert shown() == still, (still, shown())
            assert len(changes) == count, "the picture went dark in a takeover"
            hold(0.5, (backup, [OPEN, 60, 30, 255]))
            assert shown() == (decibel(60), still[1], still[2]), (still, shown())
            print("PASS the backup desk takes over when the first is silent; nothing moves or goes dark, then only what it moves")

            both = (main, [OPEN, 10, 10, 0]), (backup, [OPEN, 60, 30, 255])
            standing(1, *both)
            backup.priority = 120
            standing(2, *both)
            still = shown()
            for _ in range(3):
                backup.send([SHUT, 1, 1, 0], options=0x40)
            ended = time.monotonic()
            while "(stream ended)" not in log.read_text():
                assert time.monotonic() - ended < 2, "a stream that ended is still held"
                hold(0.1, both[0])
            standing(1, both[0])
            assert shown() == still and len(changes) == count, (still, shown())
            assert "(priority 120 over 100)" in daemon_log.wait(log, "(priority 120 over 100)")
            print("PASS the higher priority is live, and the end of its stream gives way at once, not after 2.5 s")

            for _ in range(5):
                main.send([OPEN, 50, 10, 0], sync=7999)
                watch(0.05)
            hold(0.4, (main, [OPEN, 50, 10, 0]))
            assert shown()[0] == decibel(50), shown()
            for _ in range(5):
                main.send([OPEN, 70, 10, 0], to=group)
                watch(0.05)
            watch(0.3)
            assert shown()[0] == decibel(70), ("multicast is not heard", shown())
            for _ in range(5):
                stranger.send([SHUT, 90, 90, 255], to=group)
                main.send([OPEN, 70, 10, 0], to=group)
                watch(0.05)
            hold(0.4, (main, [OPEN, 70, 10, 0]))
            assert shown()[0] == decibel(70) and len(changes) == count, (shown(), changes[count:])
            joined, name = [], None
            for line in Path("/proc/net/igmp").read_text().splitlines()[1:]:
                if not line.startswith("\t"):
                    name = line.split()[1]
                elif line.split()[0] == socket.inet_aton(group[0])[::-1].hex().upper():
                    joined.append(name)
            assert joined == ["lo"], joined
            print("PASS a synchronized stream is used at once, and multicast is heard from granted desks, on the granted interface only")

            steady = (main, [OPEN, 70, 10, 0])
            still = shown()
            for _ in range(10):
                main.send([SHUT, 200, 200, 255], start=0xDD)
                hold(0.05, steady)
            hold(0.4, steady)
            assert shown() == still and len(changes) == count, (still, shown(), changes[count:])
            assert log.read_text().count("priorities for single channels") == 1
            print("PASS priorities for single channels between the levels change nothing and are told once")

            if package:
                # At the backup desk's address. Before each packet of levels it sends one with start code DD, here with
                # zero for every channel: "do not use my levels".
                ends = log.read_text().count("(stream ended)")
                foreign = package.sACNsender(bind_address=BACKUP, bind_port=0, source_name="Another desk", cid=(7,) * 16,
                                             universeDiscovery=False)
                foreign.manual_flush = True
                foreign.start()
                try:
                    foreign.activate_output(universe)
                    out = foreign[universe]
                    out.multicast, out.priority = True, 150
                    out.per_address_priority = (0,) * 512
                    out.dmx_data = (OPEN, 20, 20, 255)
                    foreign.manual_flush = False
                    standing(2, steady)
                    assert shown() == still, (still, shown())
                    assert "(priority 150 over 100)" in daemon_log.wait(log, "(priority 150 over 100)")
                    out.dmx_data = (OPEN, 80, 20, 255)
                    hold(0.5, steady)
                    assert shown() == (decibel(80), still[1], still[2]), (still, shown())
                    foreign.deactivate_output(universe)
                    until = time.monotonic() + 2
                    while log.read_text().count("(stream ended)") == ends:
                        assert time.monotonic() < until, "the package's end of its stream is not heard"
                        hold(0.1, steady)
                    standing(1, steady)
                finally:
                    foreign.stop()
                assert len(changes) == count, changes[count:]
                assert log.read_text().count("priorities for single channels") == 1
                print("PASS the package sacn %s takes over by multicast, moves one control and ends, and its priorities for single channels are ignored" % PACKAGE)

            aux = levels(cli)[5]
            ask = b"Art-Net\0\0\x20\0\x0e\0\0"
            for address in (MAIN, BACKUP, STRANGER):
                with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
                    s.setsockopt(socket.SOL_SOCKET, socket.SO_BROADCAST, 1)
                    s.bind((address, 0))
                    for n in range(20):
                        s.sendto(ask, ("127.255.255.255", poll_port))
                        if address == MAIN:
                            # Levels too, as an old desk does. They are not used, and it is no stranger.
                            s.sendto(art(20, 1 + n, bytes([1 + n, 0])), ("127.255.255.255", poll_port))
            replies = {address: [] for address in ears}
            until = time.monotonic() + 3
            while time.monotonic() < until:
                main.send([OPEN, 70, 10, 0])
                for ear in select.select(list(ears.values()), [], [], 0.05)[0]:
                    raw, sender = ear.recvfrom(2048)
                    replies[ear.getsockname()[0]].append((raw, sender))
            # A second one if the first left between two of the polls.
            assert len(replies[MAIN]) in (1, 2) and not replies[BACKUP] and not replies[STRANGER], replies
            raw, sender = replies[MAIN][0]
            assert sender == (LOCAL, poll_port) and len(raw) == 239 and raw[:10] == b"Art-Net\0\0\x21", raw.hex()
            port = (raw[18] & 127) << 8 | (raw[19] & 15) << 4 | raw[190] & 15
            assert (socket.inet_ntoa(raw[10:14]), port, raw[173], raw[174] >> 7) == (LOCAL, 19, 1, 1), raw.hex()
            assert b"show" not in raw.lower() and raw[26:34] == b"FreeMix\0", raw.hex()
            assert stats()[("lighting.packets_refused", "2")] == 40 and levels(cli)[5] == aux, (stats(), aux, levels(cli)[5])
            assert log.read_text().count("broadcasts its levels") == 1
            print("PASS a granted desk that broadcasts its levels is told so once and is not counted as a stranger; the levels are not used")
            print("PASS twenty polls of a granted desk at once are answered once a second at most, with its universe, and nobody else gets any")

            def ride(seconds):
                """A desk at HERTZ that opens and shuts the gate every half second, and rides a fader all the time."""
                hold(0.5, (main, [OPEN, 70, 10, 0]))
                assert lit
                changes.clear()
                presses, gate, start, n = [], OPEN, time.monotonic(), 0
                while (now := time.monotonic() - start) < seconds:
                    if int(now * 2) % 2 != (gate == SHUT):
                        gate = SHUT if gate == OPEN else OPEN
                        presses.append((time.monotonic(), gate == OPEN))
                    main.send([gate, 1 + n % 250, 10, 0])
                    n += 1
                    watch(max(0, start + n / HERTZ - time.monotonic()))
                assert n > 0.9 * seconds * HERTZ, n
                hold(0.5, (main, [gate, 123, 10, 0]))
                assert [on for _, on in changes] == [on for _, on in presses], (presses, changes)
                assert shown()[0] == decibel(123), shown()
                return max(seen - asked for (asked, _), (seen, _) in zip(presses, changes)), len(presses)

            first = missed(cli)
            calm, _ = ride(SECONDS)
            second = missed(cli)
            sent = multiprocessing.Value("L", 0)
            other = multiprocessing.Process(target=flood, args=((*target, universe), SECONDS + 1, sent), daemon=True)
            refused = stats()[("lighting.packets_refused", "1")]
            other.start()
            slowest, presses = ride(SECONDS)
            other.join(timeout=20)
            third = missed(cli)
            until = time.monotonic() + 5
            while True:
                hold(0.5, (main, [OPEN, 123, 10, 0]))
                now = stats()
                counted = now[("lighting.packets_refused", "1")] - refused
                if counted > 0.95 * sent.value or time.monotonic() > until:
                    break
            quiet, busy = [tuple(b - a for a, b in zip(*pair)) for pair in ((first, second), (second, third))]
            print("%d packets of a stranger in %d s, %d of them counted, %d turns cut short" % (
                sent.value, SECONDS + 1, counted, now[("lighting.reads_cut", "1")]))
            print("%d gate changes: the slowest reached the output after %d ms, without the flood after %d ms" % (
                presses, slowest * 1000, calm * 1000))
            print("late and skipped frames: %s in the flood, %s in the ten seconds before" % (busy, quiet))
            assert sent.value > 0.9 * FLOOD * SECONDS, "the flood was too thin"
            assert counted > 0.95 * sent.value, "packets were lost before anybody saw them"
            assert "packets from ungranted senders" in daemon_log.wait(log, "packets from ungranted senders")
            late = slowest > BOUND or any(busy)
            if late and (any(quiet) or calm > BOUND):
                print("NO VERDICT: the show was late without the flood as well")
                return 75
            assert slowest <= BOUND, slowest
            assert not any(busy), busy
            print("PASS a flood of %d packets a second loses no change of a desk, holds none up for %d ms and makes no frame late" % (
                FLOOD, BOUND * 1000))
        finally:
            stop(daemon)
        assert daemon.returncode == 0, daemon.returncode
    if not package:
        print("NEEDS python package sacn %s for one part, found %s; all other parts passed. Put what tools/e2e/lighting_requirements.txt lists into a virtual "
              "environment of your own (pip with --no-deps --only-binary :all: --require-hashes) and name its python3 in FM_SACN_PYTHON" % (PACKAGE, found))
        return 77
    return 0


if __name__ == "__main__":
    sys.exit(run())
