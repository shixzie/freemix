"""OR-016. A daemon publishes the fixture. The judge supplies known clocks,
metadata and samples over loopback and reads the files independently."""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import socket
import struct
import subprocess
import time

CAMERA, DECK = 3, 4
FPS, SAMPLES = 25, 1920
FIRST, STEP = 7_010_019, 400_000
HEADER = struct.Struct("<BBqHI")
BAD = {5, 8, 11, 14}
LAST = 91


def prepare(bin_dir, show):
    subprocess.run([bin_dir + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL, timeout=15)
    manifest = show / "project.json"
    data = json.loads(manifest.read_text())
    p = data["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": 160, "height": 96}, rate=rate)
    p["replay"].update(sources=[{"value": CAMERA}], retention_seconds=60)
    inputs = {r["id"]["value"]: r for r in p["inputs"]}
    inputs[CAMERA]["kind"] = {"NetworkStream": {"config": {"url": "rtsp://127.0.0.1:1/unused", "transport": "RtspTcp"}}}
    inputs[DECK]["kind"] = "Replay"
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    manifest.write_text(json.dumps(data))
    for directory in ("home", "out"):
        (show.parent / directory).mkdir()


def read_template(stream, fps=FPS):
    for _ in range(100):
        header = stream.read(HEADER.size)
        assert len(header) == HEADER.size, "short OMT header"
        version, kind, _, extra, size = HEADER.unpack(header)
        assert version == 1 and extra <= size <= 16 << 20, "invalid OMT header"
        data = stream.read(size)
        assert len(data) == size, "short OMT payload"
        if kind != 2:
            continue
        assert size - extra > 32, "missing VMX picture"
        codec, w, h, num, den, _, flags, _ = struct.unpack_from("<4sIIIIfII", data)
        assert (codec, w, h, num, den, flags) == (b"VMX1", 160, 96, fps, 1, 18), "wrong VMX template"
        return data[:size - extra]
    raise AssertionError("publisher sent no VMX picture")


def template(port, fps=FPS):
    """Take one compressed picture from this daemon's own publisher."""
    with socket.create_connection(("127.0.0.1", port), timeout=5) as peer, peer.makefile("rb") as stream:
        subscribe = b'<OMTSubscribe Video="true" />'
        peer.sendall(HEADER.pack(1, 1, 0, 0, len(subscribe)) + subscribe)
        return read_template(stream, fps)


def packets(body, n):
    assert 1 <= n <= LAST
    tick = FIRST + n * STEP
    note = f'<Frame i="{n}"/>'.encode() + b"\x00"
    if n == 8:
        body = b"XXXX" + body[4:]
    elif n == 11:
        body = body[:35]
    elif n == 14:
        body = body[:24] + struct.pack("<I", 19) + body[28:]
    video = HEADER.pack(1, 2, tick, len(note), len(body) + len(note)) + body + note
    planes = (n / 128, -0.125, 0.0, 0.5)
    # Channel three is silent and absent on the wire.
    payload = struct.pack("<4sIIIII", b"FPA1", 48_000, SAMPLES, 4, 11, 0)
    payload += b"".join(struct.pack("<f", planes[i]) * SAMPLES for i in (0, 1, 3))
    audio = HEADER.pack(1, 4, tick + (n == 5), 0, len(payload)) + payload
    return video, audio, struct.pack("<4f", *planes) * SAMPLES


def send(peer, body, start, end):
    anchor = time.monotonic()
    for n in range(start, end):
        video, audio, _ = packets(body, n)
        time.sleep(max(0, anchor + (n - start) / FPS - time.monotonic()))
        peer.sendall(video + audio if n % 2 else audio + video)


def crc_entry(value):
    for _ in range(8):
        value = (value >> 1) ^ (0x82F63B78 if value & 1 else 0)
    return value


# Replay uses Castagnoli CRC-32C, not the IEEE polynomial in zlib.crc32.
CRC = tuple(map(crc_entry, range(256)))


def crc32c(data):
    value = 0xFFFFFFFF
    for byte in data:
        value = CRC[(value ^ byte) & 255] ^ (value >> 8)
    return value ^ 0xFFFFFFFF


def block(stream):
    data = stream.read(64)
    assert len(data) == 64, ("short replay block", stream.name, stream.tell())
    assert crc32c(data[:60]) == struct.unpack_from("<I", data, 60)[0], ("block checksum", stream.name, stream.tell())
    return data


def scan(body, store, last=LAST):
    """Check a single sender connection. Rejected pairs leave time gaps,
    never sequence gaps, and no segment may span a missing picture."""
    assert 1 <= last <= LAST
    expected = {n: seq for seq, n in enumerate(n for n in range(1, last + 1) if n not in BAD)}
    found = {}
    origins = set()
    for path in (store / "media").glob("*.fmr"):
        with path.open("rb") as f:
            magic, camera, segment, source, w, h, origin, channels = struct.unpack_from("<8sQQQII16sI", block(f))
            assert (magic, camera, source, w, h, channels) == (b"FMXRVMX1", CAMERA, 0, 160, 96, 4), ("file header", path)
            assert segment and path.name == f"c{camera}-s{segment}.fmr", ("file name", path)
            origins.add(origin)
            assert any(origin) and len(origins) == 1, ("source identity", path)
            count = 0
            previous = end_ns = None
            while True:
                at = f.tell()
                record = block(f)
                if record[:8] == b"FMXEND01":
                    assert count and struct.unpack_from("<qQ", record, 8) == (end_ns, count), ("end mark", path)
                    assert not f.read(1), ("trailing bytes", path)
                    break
                assert record[:8] == b"FMFRAM01", ("frame header", path, at)
                pts, duration, samples, sequence, tick, epoch, image_crc, pcm_crc, size = struct.unpack_from("<qIIQQQIII", record, 8)
                n, remainder = divmod(tick - FIRST, STEP)
                assert not remainder and n in expected and n not in found, ("sender timestamp", tick)
                assert sequence == expected[n], ("capture sequence", n, sequence)
                assert not count or previous == (n - 1, epoch), ("joined frames", previous, n, epoch)
                video, _, pcm = packets(body, n)
                assert (duration, samples, size) == (STEP * 100, SAMPLES, len(video)), ("frame dimensions", n)
                assert f.read(size) == video, ("camera packet", n)
                assert f.read(len(pcm)) == pcm, ("PCM", n)
                assert (image_crc, pcm_crc) == (crc32c(video), crc32c(pcm)), ("payload checksum", n)
                found[n] = (pts, sequence, path, at + 64 + size // 2)
                previous, end_ns = (n, epoch), pts + duration
                count += 1
    assert found.keys() == expected.keys(), ("missing pictures", sorted(expected.keys() - found.keys()))
    assert len({pts - n * STEP * 100 for n, (pts, *_) in found.items()}) == 1, "changed sender spacing"
    return found


def main():
    # replay_export reserves loopback ports on import. Keep that and all
    # daemon setup out of the file-only judge.
    import replay_export as rx
    import replay_roots

    root = Path(rx.WORK).resolve()
    show, store = root / "show.freemix", root / "store"

    class Station(replay_roots.Station):
        def __init__(self, port):
            self.dir, self.log = str(root), str(root / "daemon.log")
            self.http, self.control, self.program = rx.ports(3)
            self.args = [rx.BIN + "/freemixd", "serve", str(show), "--native-media", "--port", str(self.http),
                         "--control-listen", f"127.0.0.1:{self.control}", "--replay-dir", str(store),
                         "--replay-export-dir", str(root / "out"), "--replay-max-mib", "64",
                         "--allow-replay", str(CAMERA), "--replay-vmx", str(CAMERA), "--replay-audio-channels", "4",
                         "--omt-input", f"{CAMERA}=127.0.0.1:{port}", "--omt-output", f"program=127.0.0.1:{self.program}",
                         "--omt-output-mode", "program=vmx10-alpha"]

    prepare(rx.BIN, show)
    with socket.create_server(("127.0.0.1", 0)) as source:
        source.settimeout(10)
        port = source.getsockname()[1]
        with Station(port) as daemon, source.accept()[0] as peer:
            peer.settimeout(5)
            body = template(daemon.program)
            # An event of about a second after the last rejected pair. `capture-last` takes 5 s or more, and the marks are
            # set while pictures arrive.
            with ThreadPoolExecutor(1) as pool:
                send(peer, body, 1, 25)
                mark = pool.submit(daemon.do, "replay", "mark-in")
                send(peer, body, 25, 45)
                assert mark.result().returncode == 0
                send(peer, body, 45, 55)
                mark = pool.submit(daemon.do, "replay", "mark-out")
                send(peer, body, 55, 64)
                assert mark.result().returncode == 0
            assert daemon.do("replay", "capture").returncode == 0
            send(peer, body, 64, LAST + 1)
            time.sleep(0.3)
            assert daemon.stop() == 0
        saved = scan(body, store)
        print(f"PASS {len(saved)} original VMX10-alpha packets, exact sender timing and four-channel PCM")
        # This is the disposable store created above. Simulate a process
        # dying part-way through its final picture.
        _, _, tail, cut = saved.pop(LAST)
        with tail.open("r+b") as f:
            f.truncate(cut)
        with Station(port) as back, source.accept()[0]:
            event, = back.status()["events"]
            assert event["complete"]
            assert back.do("replay", "cue", DECK, event["id"], "--angle", CAMERA).returncode == 0
            deck = next(d for d in back.status()["players"] if d["input"] == DECK)
            assert deck["angle"] == CAMERA and deck["event"] == event["id"]
            assert back.do("replay", "play", DECK, "--speed", 100).returncode == 0
            assert back.stop() == 0
        assert scan(body, store, LAST - 1) == saved, "remount changed an earlier frame"
        print("PASS remount retained every earlier pair and cued a saved angle after truncation")


if __name__ == "__main__":
    main()
