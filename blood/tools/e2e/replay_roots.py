"""Exercise eight camera directories, a hard stop, reordered grants and every saved angle."""
from copy import deepcopy
import json
import os
from pathlib import Path
import struct
import subprocess
import time

import replay_export as rx


BASE = Path(rx.WORK).resolve()
SHOW = BASE / "angles.freemix"
CAMERAS = tuple(range(101, 109))
DECK = 120
CHANNELS = (0.125, -0.25, 0.5, -0.75)
SOUND = int(os.environ.get("REPLAY_ROOTS_CHANNELS", "4"))
FPS = int(os.environ.get("REPLAY_ROOTS_FPS", "30"))
assert SOUND in (2, 4) and FPS in (30, 60, 120, 240)
MIB = {30: 128, 60: 128, 120: 192, 240: 320}[FPS]
NS = 1_000_000_000


def camera_clip():
    # A constant, different value per channel makes remixing and truncation
    # visible in the segments, independent of a meter reading.
    assets = SHOW / "assets"
    assets.mkdir(exist_ok=True)
    levels = "|".join(map(str, CHANNELS))
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color=c=blue:size=64x48:rate={FPS}:duration=20",
                    "-f", "lavfi", "-i", f"aevalsrc={levels}:s=48000:c=quad:d=20", "-c:v", "ffv1", "-c:a", "pcm_s16le",
                    assets / "channels.mkv"], check=True, timeout=20)


def prepare():
    subprocess.run([rx.BIN + "/freemix-cli", "new", SHOW], check=True, stdout=subprocess.DEVNULL)
    if SOUND == 4:
        camera_clip()
    manifest = SHOW / "project.json"
    data = json.loads(manifest.read_text())
    show = data["project"]
    rate = {"num": FPS, "den": 1}
    show["settings"]["frame_rate"] = rate
    show["settings"]["video"].update(dims={"width": 64, "height": 48}, rate=rate)
    show["replay"].update(sources=[{"value": c} for c in CAMERAS], retention_seconds=60)
    source = next(i for i in show["inputs"] if i["id"]["value"] == 1)
    strip = next(s for s in show["input_audio_strips"] if s["input"]["value"] == 1)
    for n in (*CAMERAS, DECK):
        row, audio = deepcopy(source), deepcopy(strip)
        row.update(id={"value": n}, name=f"Angle {n}", kind="Replay" if n == DECK else "Color")
        audio["input"] = {"value": n}
        if SOUND == 4 and n == CAMERAS[0]:
            row["kind"] = {"Media": {"asset_uri": "asset://channels.mkv"}}
        if SOUND == 4 and n in (CAMERAS[0], DECK):
            offset = 2 if n == DECK else 0
            audio["state"]["channel_map"] = {"channels": 4, "routes": [
                {"source": offset, "side": "Left"}, {"source": offset + 1, "side": "Right"}]}
        show["inputs"].append(row)
        show["input_audio_strips"].append(audio)
    manifest.write_text(json.dumps(data))
    for name in ("out", "home", *(f"camera {c}" for c in CAMERAS)):
        (BASE / name).mkdir()


class Station(rx.Daemon):
    def __init__(self, cameras):
        self.dir, self.log = str(BASE), str(BASE / "daemon.log")
        self.http, self.control = rx.ports(2)
        self.args = [rx.BIN + "/freemixd", "serve", str(SHOW), "--native-media", "--port", str(self.http),
                     "--control-listen", f"127.0.0.1:{self.control}", "--replay-dir", str(BASE / "store"),
                     "--replay-export-dir", str(BASE / "out"), "--replay-max-mib", str(MIB)]
        if SOUND == 4:
            self.args.extend(["--replay-audio-channels", "4"])
        for c in cameras:
            self.args.extend(["--allow-replay", str(c), "--replay-camera-dir", f"{c}={BASE}/camera {c}"])

    def __enter__(self):
        try:
            self.launch()
            return self
        except BaseException:
            self.kill()
            raise

    def kill(self):
        if hasattr(self, "p") and self.p.poll() is None:
            self.p.kill()
            self.p.wait(timeout=10)

    def __exit__(self, *unused):
        self.kill()


def saved(status):
    assert not any(f"camera {c}" in json.dumps(status) for c in CAMERAS)
    assert sorted(row["input"] for row in status["recorded"] if row["bytes"]) == list(CAMERAS), status["recorded"]
    event, = status["events"]
    assert event["complete"] and sorted(event["angles"]) == list(CAMERAS), event
    assert event["out_frame"] - event["in_frame"] == 5 * FPS, event
    return event["id"], event["in_frame"], event["out_frame"]


def capture(d):
    deadline = time.monotonic() + 25
    time.sleep(5.5)
    while d.cli("replay", "capture-last", 5).returncode != 0:
        if time.monotonic() >= deadline:
            raise AssertionError((d.last.stderr[-300:], d.status()["recorded"]))
        time.sleep(0.25)
    # Capture protects each angle immediately. The event stays incomplete
    # until the open segments covering its tail have closed on every disk.
    status = d.status()
    event, = status["events"]
    deadline = time.monotonic() + 8
    while not event["complete"] and time.monotonic() < deadline:
        time.sleep(0.1)
        status = d.status()
        updated, = status["events"]
        assert updated["id"] == event["id"]
        event = updated
    return saved(status)


def scan_segment(stream, header, camera, start, end, pictures):
    width, height = struct.unpack_from("<II", header, 32)
    assert (width, height) == (64, 48)
    correct, frames = 0, 0
    while True:
        frame = stream.read(64)
        assert len(frame) == 64, stream.name
        if frame[:8] == b"FMXEND01":
            assert struct.unpack_from("<Q", frame, 16)[0] == frames and not stream.read(1), stream.name
            return correct
        assert frame[:8] == b"FMFRAM01", frame[:8]
        frames += 1
        at, duration, count, sequence, source = struct.unpack_from("<qIIQQ", frame, 8)
        # Last tick whose integer timestamp is at or before this frame.
        tick = ((at + 1) * FPS - 1) // NS
        stream.seek(width * height * 4, 1)
        assert count == 48_000 // FPS, (camera, tick, count)
        if start <= tick < end:
            assert tick not in pictures and source == sequence, (camera, tick, source, sequence)
            assert abs(duration * FPS - NS) < FPS, (camera, tick, duration)
            pictures[tick] = (at, duration, sequence)
            if SOUND == 4 and camera == CAMERAS[0]:
                audio = stream.read(count * 16)
                assert len(audio) == count * 16
                correct += sum(sample == CHANNELS for sample in struct.iter_unpack("<4f", audio))
                continue
        stream.seek(count * SOUND * 4, 1)


def check_continuity(camera, start, end, pictures, first):
    missing = sorted(set(range(start, end)) - pictures.keys())
    assert not missing, f"camera {camera} missing {len(missing)} frames at {FPS} fps, first gap at +{missing[0] - start}"
    for tick in range(start, end):
        at, _, sequence = pictures[tick]
        if tick > start:
            last, duration, previous = pictures[tick - 1]
            assert sequence == previous + 1 and at == last + duration, (camera, tick, pictures[tick - 1], pictures[tick])
        if first:
            assert first[tick] == pictures[tick], (camera, tick, first[tick], pictures[tick])


def check_files(start, end):
    assert not list((BASE / "store").rglob("*.fmr"))
    catalog = (BASE / "store" / "replay.json").read_text()
    segments, total, correct = set(), 0, 0
    first = None
    for c in CAMERAS:
        root = BASE / f"camera {c}"
        assert str(root) not in catalog
        files = list((root / "media").glob("*.fmr"))
        assert files, c
        pictures = {}
        for path in files:
            with path.open("rb") as stream:
                header = stream.read(64)
                assert header[:8] == (b"FMXRPL04" if SOUND == 4 else b"FMXRPL01"), header[:8]
                camera, segment = struct.unpack_from("<QQ", header, 8)
                correct += scan_segment(stream, header, c, start, end, pictures)
            assert camera == c and path.name == f"c{c}-s{segment}.fmr", path.name
            assert segment not in segments, segment
            segments.add(segment)
            total += path.stat().st_size
        check_continuity(c, start, end, pictures, first)
        if first is None:
            first = pictures
    assert total <= MIB << 20, total
    print(f"PASS {FPS} fps, all {end - start} successive frames on each of eight cameras share timestamps and sequences")
    if SOUND == 4:
        assert correct >= 48_000, f"only {correct} sample frames contained all four original values"
        print(f"PASS all four source channels recorded independently in {correct:,} sample frames")
    print(f"PASS {len(segments)} sealed segments across eight directories, {total:,} bytes within {MIB} MiB")


def playlist(d, event, start, end):
    def change(*words):
        assert d.do("replay", *words).returncode == 0, words

    assert event == 1
    for i in range(1, 21):
        change("bin", "add", f"Team {i}")
    change("bin", "place", 20, "events=1")
    for _ in range(20):
        change("copy", 1)
    change("bin", "place", 3, "events=17")
    change("tag", 17, "+goal", "+home")
    change("retime", 17, start + 5, end - 5)
    change("main-angle", 17, CAMERAS[3])
    change("playlist-speed", 17, 50)
    change("playlist", DECK, "bin", 20)
    change("cue", DECK, 16)
    change("next", DECK)
    check_playlist(d, start, end)
    assert d.do("reel", "build", "Highlights", "bin=20", "playlist", "dissolve=3").returncode == 0
    reel, = d.status("reel")["reels"]
    assert [c["event"] for c in reel["clips"]] == list(range(1, 22)), reel
    clip = reel["clips"][16]
    assert (clip["angle"], clip["speed_percent"], clip["dissolve_frames"]) == (CAMERAS[3], 50, 3), clip


def check_playlist(d, start, end):
    status = d.status()
    assert len(status["bins"]) == 20, status.get("bins")
    item = next(e for e in status["events"] if e["id"] == 17)
    assert set(item["tags"]) == {"goal", "home"} and set(item["bins"]) == {20, 3}, item
    assert (item["in_frame"], item["out_frame"], item["playlist_speed"]) == (start + 5, end - 5, "Half"), item
    deck = next(p for p in status["players"] if p["input"] == DECK)
    assert deck["playlist_bin"] == 20 and 0 < len(deck["playlist"]) <= 16 and not deck["playing"], deck
    assert deck["playlist"][deck["playlist_index"]]["event"] == 17, deck
    assert (deck["angle"], deck["event"], deck["speed"]) == (CAMERAS[3], 17, "Half"), deck


def main():
    prepare()
    with Station(CAMERAS) as first:
        event, start, end = capture(first)
        first.kill()
    with Station(reversed(CAMERAS)) as back:
        assert saved(back.status()) == (event, start, end)
        for c in CAMERAS:
            assert back.do("replay", "cue", DECK, event, "--angle", c).returncode == 0, c
            deck = next(p for p in back.status()["players"] if p["input"] == DECK)
            assert deck["angle"] == c and deck["event"] == event, deck
        if FPS == 30:
            playlist(back, event, start, end)
        assert back.stop() == 0
    print("PASS five-second event and all eight angles survived SIGKILL and reversed grants")
    if FPS == 30:
        with Station(CAMERAS) as again:
            check_playlist(again, start, end)
            assert again.do("replay", "next", DECK).returncode == 0
            deck = next(p for p in again.status()["players"] if p["input"] == DECK)
            assert deck["event"] == 18 and deck["speed"] == "Full", deck
            assert again.stop() == 0
        print("PASS 20 named bins, event 17 across the deck window, 21-clip dissolve reel and paused restart")
    check_files(start, end)


if __name__ == "__main__":
    main()
