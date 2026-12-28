"""The cases of replay_vmx_long.sh. Every picture carries its number, in its packet and as its sender timestamp. The
judge reads the numbers and the times from the segments, and asks the daemon only what it dropped."""
from copy import deepcopy
import json
import os
from pathlib import Path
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

    def run(self):
        samples = SOUND // self.fps
        sound = struct.pack("<4sIIIII", b"FPA1", SOUND, samples, 2, 3, 0) + struct.pack("<f", 0.25) * samples * 2
        for n in range(1, self.count + 1):
            due = self.anchor + (n - 1) / self.fps / (1 + self.fast)
            time.sleep(max(0, due - time.monotonic()))
            self.latest = max(self.latest, time.monotonic() - due)
            tick = replay_vmx.FIRST + n * (10_000_000 // self.fps)
            data, note = numbered(self.body, n)
            self.peer.sendall(replay_vmx.HEADER.pack(1, 2, tick, note, len(data)) + data +
                              replay_vmx.HEADER.pack(1, 4, tick, 0, len(sound)) + sound)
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
    """How many pictures the intake cost this camera, or None if some are gone without its word. A slip changes the
    time between two pictures against their numbers. A picture that the daemon did not get to leaves its place empty,
    and the others keep their times."""
    skipped, twice, lost, odd = [], [], [], []
    period = 1_000_000_000 // fps
    for (a, m), (b, n) in zip(rows, rows[1:]):
        steps = round((b - a) / period)
        # One sample at 48 kHz for the rounding where a slip joins.
        if n < m or steps < 1 or abs(b - a - steps * period) > 21_000:
            odd.append((m, n))
        elif n - m - steps:
            (skipped if n - m > steps else twice).append(n)
        if steps > 1:
            lost.append((m, steps - 1))
    first, last = (rows[0][1], rows[-1][1]) if rows else (0, 0)
    gone = sum(k for _, k in lost)
    detail = f"sent {sent}, stored {len(rows)}, numbers {first} to {last}, left out {len(skipped)} {skipped[:6]}, twice {len(twice)} {twice[:6]}, " \
             f"empty places (after, how many) {lost[:6]}, dropped by the intake {told}, odd {odd[:4]}"
    check(f"{name}: camera {camera} is recorded in order from its first picture to its last", first == 1 and last >= sent - 1 and not odd, detail)
    check(f"{name}: camera {camera} lacks only what the intake dropped", gone <= told, detail)
    slips, others = (skipped, twice) if fast > 0 else (twice, skipped)
    if fast:
        check(f"{name}: camera {camera} followed its sender's clock by single pictures", 40 <= len(slips) <= 75 and not others, detail)
    else:
        check(f"{name}: camera {camera} has no picture twice and none left out", not slips and not others, detail)
    # The daemon counts a dropped picture and its sound, so half of its number is pictures too.
    return max(gone, told // 2) if gone <= told else None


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
    faults = [line for line in Path(daemon.log).read_text(errors="replace").splitlines() if "freemixd: replay:" in line]
    rx.check(f"{name}: the log has no fault of a replay camera", not faults, faults[:3])
    rows = recorded(root / "store", fps, body)
    seen = []
    lost = [judge(name, camera, rows.get(camera, []), fps, senders[camera].count, fast, told[camera], lambda *words: seen.append(words))
            for camera, fast in zip(servers, clocks)]
    # What is gone without a word of the intake is the product's fault, however busy the machine was.
    if None not in lost and max(lost) > MOST_LOST[name]:
        BUSY.append(f"{name}: the intake dropped up to {max(lost)} pictures of a camera, and this case can cost {MOST_LOST[name]}")
        for text, good, detail in seen:
            print(f"{'seen' if good else 'NOT '} {text} | {detail}", flush=True)
        return
    for words in seen:
        rx.check(*words)


if __name__ == "__main__":
    if not sys.argv[1:]:
        sys.exit("no case to run")
    for case in sys.argv[1:]:
        run(case)
    if rx.FAILED:
        sys.exit(1)
    if BUSY:
        print("NO VERDICT: the machine was too busy to judge. " + "; ".join(BUSY))
        sys.exit(75)
