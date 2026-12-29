"""The cases of replay_vmx_long.sh. Every picture carries its number, in its packet and as its sender timestamp. The
judge reads the numbers and the times from the segments, and asks the daemon only what it dropped. `--self-test` shows it
recordings that are made up here, right ones and wrong ones, and needs no daemon."""
from copy import deepcopy
import json
import os
from pathlib import Path
import re
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import urllib.request

import replay_export as rx
import replay_roots
import replay_vmx

SOUND = 48_000
STALL_MS = int(os.environ.get("VMX_STALL_MS", "100"))
# fps, seconds, and by how much each sender's clock is fast.
CASES = {"stall": (50, 60, (0, 0, 0, 0)), "drift": (25, 150, (0.016, -0.016))}
# What the stop itself can cost a camera: the pictures that arrive while the daemon stands still, 5 at 50 fps, and one
# that waited when it stopped. More than that was lost to a machine with too much other work, and drift has no stop.
MOST_LOST = {"stall": -(-STALL_MS * 50 // 1000) + 1, "drift": 0}
BUSY = []
# What the daemon says of a machine whose disk takes long to flush. It names no camera, and nothing is lost by it.
SLOW_DISK = "freemixd: replay: the disk is slow: what was recorded 2 s ago is not safe from a power cut yet"
# The two that may follow it.
STILL_SLOW = re.compile(r"freemixd: replay: the disk is still slow: it is \d+ s behind, and what was recorded since is not safe from a power cut yet")
CAUGHT_UP = re.compile(r"freemixd: replay: the disk has caught up\. It was up to \d+ s behind")
NOTICES = []


def prepare(root, fps, cameras):
    show = root / "show.freemix"
    subprocess.run([rx.BIN + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL, timeout=15)
    data = json.loads((show / "project.json").read_text())
    p = data["project"]
    rate = {"num": fps, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": 160, "height": 96}, rate=rate)
    p["replay"].update(sources=[{"value": c} for c in cameras], retention_seconds=600)
    source = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    for c in cameras:
        row, audio = deepcopy(source), deepcopy(strip)
        row.update(id={"value": c}, name=f"Camera {c}",
                   kind={"NetworkStream": {"config": {"url": "rtsp://127.0.0.1:1/unused", "transport": "RtspTcp"}}})
        audio["input"] = {"value": c}
        p["inputs"].append(row)
        p["input_audio_strips"].append(audio)
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    (show / "project.json").write_text(json.dumps(data))
    for directory in ("home", "out"):
        (root / directory).mkdir()
    return show


class Station(replay_roots.Station):
    def __init__(self, root, show, senders):
        self.dir, self.log = str(root), str(root / "daemon.log")
        self.http, self.control, self.program = rx.ports(3)
        self.args = [rx.BIN + "/freemixd", "serve", str(show), "--native-media", "--port", str(self.http),
                     "--control-listen", f"127.0.0.1:{self.control}", "--replay-dir", str(root / "store"),
                     "--replay-export-dir", str(root / "out"), "--replay-max-mib", "2048",
                     "--omt-output", f"program=127.0.0.1:{self.program}", "--omt-output-mode", "program=vmx10-alpha"]
        for camera, port in senders.items():
            self.args += ["--allow-replay", str(camera), "--replay-vmx", str(camera), "--omt-input", f"{camera}=127.0.0.1:{port}"]


def numbered(body, n):
    note = f'<Frame i="{n}"/>'.encode() + b"\x00"
    return body + note, len(note)


class Sender(threading.Thread):
    """Sends picture n when its own clock says n / fps."""
    def __init__(self, peer, body, fps, count, fast, anchor):
        super().__init__(daemon=True)
        self.peer, self.body, self.fps, self.count, self.fast, self.anchor = peer, body, fps, count, fast, anchor
        self.sent, self.latest = 0, 0.0
        self.late, self.held = [0.0] * (count + 1), 0.0  # For each picture, and the longest that one send took.

    def run(self):
        samples = SOUND // self.fps
        sound = struct.pack("<4sIIIII", b"FPA1", SOUND, samples, 2, 3, 0) + struct.pack("<f", 0.25) * samples * 2
        for n in range(1, self.count + 1):
            due = self.anchor + (n - 1) / self.fps / (1 + self.fast)
            time.sleep(max(0, due - time.monotonic()))
            begun = time.monotonic()
            self.late[n] = begun - due
            self.latest = max(self.latest, begun - due)
            tick = replay_vmx.FIRST + n * (10_000_000 // self.fps)
            data, note = numbered(self.body, n)
            self.peer.sendall(replay_vmx.HEADER.pack(1, 2, tick, note, len(data)) + data +
                              replay_vmx.HEADER.pack(1, 4, tick, 0, len(sound)) + sound)
            self.held = max(self.held, time.monotonic() - begun)
            self.sent = n


def recorded(store, fps, body):
    """For each camera its pictures in the order of their time: (time, number)."""
    out, step, samples = {}, 10_000_000 // fps, SOUND // fps
    for path in (store / "media").glob("*.fmr"):
        with path.open("rb") as f:
            magic, camera = struct.unpack_from("<8sQ", replay_vmx.block(f))
            assert magic == b"FMXRVMX1", path
            while True:
                record = replay_vmx.block(f)
                if record[:8] == b"FMXEND01":
                    assert not f.read(1), ("trailing bytes", path)
                    break
                assert record[:8] == b"FMFRAM01", ("frame header", path, f.tell())
                at, duration, count, _, tick, _, _, _, size = struct.unpack_from("<qIIQQQIII", record, 8)
                n, rest = divmod(tick - replay_vmx.FIRST, step)
                data, note = numbered(body, n)
                assert not rest and (duration, count) == (step * 100, samples), ("frame", path, n)
                # The packet as it was sent, behind its OMT header.
                assert f.read(size) == replay_vmx.HEADER.pack(1, 2, tick, note, len(data)) + data, ("camera packet", path, n)
                assert f.read(samples * 8) == struct.pack("<f", 0.25) * samples * 2, ("sound", path, n)
                out.setdefault(camera, []).append((at, n))
    return {camera: sorted(rows) for camera, rows in out.items()}


def dropped(daemon, cameras):
    """What the daemon says that it threw away itself, for each camera. Its OMT intake holds three pictures."""
    ask = urllib.request.Request(f"http://127.0.0.1:{daemon.http}/api/media/status", headers={"Authorization": f"Bearer {rx.OPERATOR}"})
    rows = json.loads(urllib.request.urlopen(ask, timeout=20).read())["omt"]["inputs"]
    return {row["input"]: row["dropped"] for row in rows if row["input"] in cameras}


def judge(name, camera, rows, fps, sent, fast, told, check):
    """How many pictures the intake cost this camera, or None if that cannot be all that is wrong: some are gone without
    its word, some are out of order, or there are none. A slip changes the time between two pictures against their
    numbers. A picture that the daemon did not get to leaves its place empty, and the others keep their times."""
    skipped, twice, lost, odd = [], [], [], []
    period = 1_000_000_000 // fps
    for (a, m), (b, n) in zip(rows, rows[1:]):
        steps = round((b - a) / period)
        # One sample at 48 kHz for the rounding where a slip joins.
        # Slips are of one picture. Only where many are missing can more of them have come together.
        if n < m or steps < 1 or abs(b - a - steps * period) > 21_000 or abs(n - m - steps) > 1 + abs(fast) * steps:
            odd.append((m, n))
        elif n - m - steps:
            (skipped if n - m > steps else twice).append(n)
        # A slip within a gap is no loss: a slow sender's makes the gap longer than what is missing, a fast one's shorter.
        if min(steps, n - m) > 1:
            lost.append((m, min(steps, n - m) - 1))
    first, last = (rows[0][1], rows[-1][1]) if rows else (0, 0)
    # Also those before the first and behind the last, or a recording that stopped early would look like a busy machine.
    # The very last one may still be waiting for the next.
    early, late = (first - 1, max(0, sent - 1 - last)) if rows else (0, sent)
    gone = sum(k for _, k in lost) + early + late
    # The status has one number for the pictures and their sounds, and each lost picture is in it with its sound.
    counted = (told + 1) // 2
    detail = f"sent {sent}, stored {len(rows)}, numbers {first} to {last}, left out {len(skipped)} {skipped[:6]}, twice {len(twice)} {twice[:6]}, " \
             f"empty places (after, how many) {lost[:6]}, missing at the start {early} and at the end {late}, " \
             f"dropped by the intake {told} pictures and sounds, odd {odd[:4]}"
    check(f"{name}: camera {camera} is recorded in order from its first picture to its last", first == 1 and last >= sent - 1 and not odd, detail)
    check(f"{name}: camera {camera} lacks only what the intake dropped", gone <= counted, detail)
    slips, others = (skipped, twice) if fast > 0 else (twice, skipped)
    if fast:
        check(f"{name}: camera {camera} followed its sender's clock by single pictures", 40 <= len(slips) <= 75 and not others, detail)
    else:
        check(f"{name}: camera {camera} has no picture twice and none left out", not slips and not others, detail)
    return max(gone, told // 2) if rows and not odd and gone <= counted else None


def camera_faults(log):
    """The replay lines of a daemon's log that are a fault, and how many notices of a slow disk there were."""
    lines = [line.strip() for line in log.splitlines() if "freemixd: replay:" in line]
    slow = [line for line in lines if line == SLOW_DISK or STILL_SLOW.fullmatch(line)]
    return [line for line in lines if line not in slow and not CAUGHT_UP.fullmatch(line)], len(slow)


def whose(name, camera, rows, fps, late, held):
    """Said and not judged: a picture that was lost because the sender stood still and then sent many at once was itself sent
    late. One that the daemon did not get to was sent on time."""
    gaps = [(m, n) for (a, m), (b, n) in zip(rows, rows[1:]) if min(round((b - a) * fps / 1_000_000_000), n - m) > 1]
    lost = [n for m, k in gaps for n in range(m + 1, k)]
    behind = [n for n in lost if late[n] > 3 / fps]
    line = f"SEEN {name}: camera {camera}: {len(behind)} of {len(lost)} lost pictures were sent more than {3000 // fps} ms late, by the test's own sender; " \
           f"of all pictures {sum(x > 3 / fps for x in late)} were; one send took {held * 1000:.0f} ms at most"
    print(line, flush=True)
    for m, k in gaps:
        those = [late[n] * 1000 for n in range(m + 1, k)]
        print(f"SEEN {name}: camera {camera}: {m / fps:.1f} s: {len(those)} lost after picture {m}, sent {min(those):.0f} to {max(those):.0f} ms late", flush=True)
    return len(behind), len(lost)


def too_busy(name, lost):
    """What is out of order or gone without a word of the intake is the product's fault, however busy the machine was."""
    return None not in lost and max(lost) > MOST_LOST[name]


def run(name):
    fps, seconds, clocks = CASES[name]
    root = Path(rx.WORK).resolve() / name
    root.mkdir()
    servers = {101 + i: socket.create_server(("127.0.0.1", 0)) for i in range(len(clocks))}
    show = prepare(root, fps, servers)
    peers = {}
    with Station(root, show, {c: s.getsockname()[1] for c, s in servers.items()}) as daemon:
        for camera, server in servers.items():
            server.settimeout(20)
            peers[camera] = server.accept()[0]
            peers[camera].settimeout(20)
        body = replay_vmx.template(daemon.program, fps)
        anchor = time.monotonic() + 1
        # Each begins at another point of the show's tick.
        senders = {c: Sender(peers[c], body, fps, int(seconds * fps * (1 + fast)), fast, anchor + i / len(clocks) / fps)
                   for i, (c, fast) in enumerate(zip(servers, clocks))}
        for s in senders.values():
            s.start()
        if name == "stall":
            time.sleep(max(0, anchor + 0.8 - time.monotonic()))
            daemon.p.send_signal(signal.SIGSTOP)
            stopped = time.monotonic()
            time.sleep(STALL_MS / 1000)
            daemon.p.send_signal(signal.SIGCONT)
            print(f"stall: the daemon stood still for {(time.monotonic() - stopped) * 1000:.0f} ms", flush=True)
        for s in senders.values():
            s.join(seconds + 60)
        time.sleep(0.5)
        told = dropped(daemon, servers)
        rx.check(f"{name}: the daemon took every picture and ended well",
                 all(s.sent == s.count for s in senders.values()) and daemon.stop() == 0,
                 "latest send ms: " + ", ".join(f"{s.latest * 1000:.0f}" for s in senders.values()))
    for connection in (*peers.values(), *servers.values()):
        connection.close()
    faults, slow = camera_faults(Path(daemon.log).read_text(errors="replace"))
    NOTICES.append(f"{name}: {slow} slow-disk notice{'' if slow == 1 else 's'}")
    rx.check(f"{name}: the log has no fault of a replay camera", not faults, f"{NOTICES[-1]} {faults[:3]}")
    rows = recorded(root / "store", fps, body)
    for camera in servers:
        whose(name, camera, rows.get(camera, []), fps, senders[camera].late, senders[camera].held)
    seen = []
    lost = [judge(name, camera, rows.get(camera, []), fps, senders[camera].count, fast, told[camera], lambda *words: seen.append(words))
            for camera, fast in zip(servers, clocks)]
    if too_busy(name, lost):
        BUSY.append(f"{name}: the intake dropped up to {max(lost)} pictures of a camera, and this case can cost {MOST_LOST[name]}")
        for text, good, detail in seen:
            print(f"{'seen' if good else 'NOT '} {text} | {detail}", flush=True)
        return
    for words in seen:
        rx.check(*words)


def self_test():
    """The judge judged: what each made-up recording of one camera has to come to."""
    wrong = []

    def film(count, fps, gone=(), twice=(), out=()):
        """Pictures 1 to count. `gone` leave their places empty, `twice` are stored again and `out` are left out, both
        with everything behind them moved by a picture."""
        rows, place = [], 0
        for n in range(1, count + 1):
            if n in out:
                continue
            for _ in range(2 if n in twice else 1):
                if n not in gone:
                    rows.append((place * 1_000_000_000 // fps, n))
                place += 1
        return rows

    def expect(what, name, rows, told, want, fault="", fast=0):
        """`want` is pass, busy or FAIL, and `fault` is in the words of a check that failed."""
        fps, seconds, _ = CASES[name]
        seen = []
        lost = [judge(name, 101, rows, fps, int(seconds * fps * (1 + fast)), fast, told, lambda *words: seen.append(words))]
        bad = [text for text, good, _ in seen if not good]
        got = "busy" if too_busy(name, lost) else "FAIL" if bad else "pass"
        good = got == want and (not fault or any(fault in text for text in bad))
        print(f"{'PASS' if good else 'FAIL'} self-test: {what}: {got}" + ("" if good else f", not {want} | {seen}"), flush=True)
        if not good:
            wrong.append(what)

    whole, some = 3000, set(range(400, 600))
    expect("a whole recording", "stall", film(whole, 50), 0, "pass")
    expect("the last picture is still waiting", "stall", film(whole - 1, 50), 0, "pass")
    expect("5 pictures dropped and counted", "stall", film(whole, 50, range(41, 46)), 10, "pass")
    expect("6 dropped, one sound not yet counted", "stall", film(whole, 50, range(41, 47)), 11, "pass")
    expect("6 gone and 3 of them counted", "stall", film(whole, 50, range(41, 47)), 6, "FAIL", "lacks only")
    expect("one gone and none counted", "stall", film(whole, 50, [900]), 0, "FAIL", "lacks only")
    expect("200 dropped and counted", "stall", film(whole, 50, some), 400, "busy")
    expect("200 dropped and counted, and the last 500 missing", "stall", film(whole - 500, 50, some), 400, "FAIL", "lacks only")
    expect("200 dropped and counted, and the first 500 missing", "stall", film(whole, 50, some | set(range(1, 501))), 400, "FAIL", "lacks only")
    late = film(whole, 50, some)
    late[1000], late[1001] = (late[1000][0], late[1001][1]), (late[1001][0], late[1000][1])
    expect("200 dropped and counted, and two in the wrong order", "stall", late, 400, "FAIL", "in order")
    late = [(at + (4_000_000 if n == 1500 else 0), n) for at, n in film(whole, 50, some)]
    expect("200 dropped and counted, and one at a wrong time", "stall", late, 400, "FAIL", "in order")
    expect("one picture twice", "stall", film(whole, 50, twice=[60]), 0, "FAIL", "twice")
    expect("one picture left out", "stall", film(whole, 50, out=[60]), 0, "FAIL", "twice")
    expect("nothing recorded", "stall", [], 0, "FAIL", "in order")
    expect("nothing recorded and everything counted", "stall", [], 2 * whole, "FAIL", "in order")
    for fast, count in ((0.016, 3810), (-0.016, 3690)):
        slips = range(60, count, 63)
        way = {"out" if fast > 0 else "twice": slips}
        other = {"twice" if fast > 0 else "out": slips}
        word = "fast" if fast > 0 else "slow"
        expect(f"a {word} sender followed by single pictures", "drift", film(count, 25, **way), 0, "pass", fast=fast)
        expect(f"a {word} sender not followed", "drift", film(count, 25), 0, "FAIL", "followed", fast)
        expect(f"a {word} sender followed the wrong way", "drift", film(count, 25, **other), 0, "FAIL", "followed", fast)
        expect(f"a {word} sender whose recording stopped 500 pictures early", "drift", film(count - 500, 25, **way), 0, "FAIL", "lacks only", fast)
        expect(f"such a recording of a {word} sender on a machine that dropped 200", "drift", film(count - 500, 25, some, **way), 400, "FAIL", "lacks only", fast)
        jump = [(at, n + (5 if fast > 0 else -5) * (n > 1000)) for at, n in film(count, 25, **way)]
        expect(f"a {word} sender with a slip of five pictures at once", "drift", jump, 0, "FAIL", "in order", fast)
        expect(f"a {word} sender of which 200 were dropped", "drift", film(count, 25, some, **way), 400, "busy", fast=fast)
    camera = "freemixd: replay: input 101 is not recorded for replay: its replay disk does not answer"
    for what, log, want in (
        ("a log with one slow-disk notice", f"freemixd: serving\n{SLOW_DISK}\n", ([], 1)),
        ("a camera's fault beside the notice", f"{SLOW_DISK}\n{camera}\n{SLOW_DISK}\n", ([camera], 2)),
        ("the notice with more words", f"{SLOW_DISK} for input 101\n", ([f"{SLOW_DISK} for input 101"], 0)),
        ("a disk that stayed slow and caught up", f"{SLOW_DISK}\nfreemixd: replay: the disk is still slow: it is 62 s behind, and what was recorded since is not safe from a power cut yet\n"
         "freemixd: replay: the disk has caught up. It was up to 70 s behind\n", ([], 2)),
        ("such an end with more words", "freemixd: replay: the disk has caught up. It was up to 70 s behind for input 101\n",
         (["freemixd: replay: the disk has caught up. It was up to 70 s behind for input 101"], 0)),
        ("another sentence of a slow disk", "freemixd: replay: the disk is slow\n", (["freemixd: replay: the disk is slow"], 0)),
    ):
        got = camera_faults(log)
        print(f"{'PASS' if got == want else 'FAIL'} self-test: {what}: {len(got[0])} faults, {got[1]} notices", flush=True)
        if got != want:
            wrong.append(what)
    # Pictures 41 to 50 are lost: by a sender that was late with them, or by a daemon that stood still.
    for what, slow, want in (("a sender that stood still", 0.4, (10, 10)), ("a daemon that stood still", 0.0, (0, 10))):
        late = [slow if 40 < n <= 50 else 0.0 for n in range(101)]
        if whose("drift", 101, film(100, 25, range(41, 51)), 25, late, 0.0) != want:
            wrong.append(what)
            print(f"FAIL self-test: {what} is not told from the other", flush=True)
    if wrong:
        sys.exit(1)
    print("PASS self-test of replay_vmx_long", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
        sys.exit(0)
    if not sys.argv[1:]:
        sys.exit("no case to run")
    for case in sys.argv[1:]:
        run(case)
    print("replay_vmx_long judged. " + "; ".join(NOTICES), flush=True)
    if rx.FAILED:
        sys.exit(1)
    if BUSY:
        print("NO VERDICT: the machine was too busy to judge. " + "; ".join(BUSY))
        sys.exit(75)
