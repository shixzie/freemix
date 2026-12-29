"""Judge six independent HAP Alpha strips in a single recording of Program.

The ordinary run is a short 384x216 rehearsal. --1080p60 additionally requires
a forecast of six on the five-layer draw, before enabling the sixth layer.
"""
import argparse
import json
import os
import subprocess
import time
from dataclasses import dataclass
from fractions import Fraction
from pathlib import Path
from program_film import whole_film

from schedule_media import header_cells, read_header

COUNT, CELLS, WINDOW = 6, 32, 120
QUICK, FULL = (384, 216, 30), (1920, 1080, 60)
SCENE, PLAYER = 45, 50


def check(ok, what):
    if not ok:
        raise ValueError(what)


def marker(layer, frame):
    """One opaque band in an otherwise transparent full-screen picture."""
    check(1 <= layer <= COUNT and 0 <= frame < 4096, (layer, frame))
    pixels = (bytes((0, 0, 0, 255)), bytes((255,) * 4))
    band = b"".join(pixels[bit] for bit in header_cells(layer, frame))
    return bytes(len(band) * (layer - 1)) + band + bytes(len(band) * (COUNT - layer))


@dataclass(frozen=True)
class Stage:
    layers: int
    accepted: int
    origin: int
    offsets: tuple
    counters: tuple
    work_us: int
    estimate: int | None


def stage(layers, size, rows, media):
    w, h, fps = size
    profile = f"HAP {w}x{h} {fps}/1"
    values = {}
    for row in rows:
        name = row["metric"]
        if not name.startswith("texture."):
            continue
        unit = "microseconds" if name in ("texture.work_p99", "texture.marginal") else "count"
        check(name not in values and row.get("subject") == profile and row.get("unit") == unit, row)
        check(type(row.get("value")) is int and row["value"] > 0, row)
        values[name] = row["value"]
    check(values.get("texture.sustained") == layers, (layers, values))
    cost = values["texture.work_p99"]
    check(cost <= (1_000_000 + fps - 1) // fps, values)
    estimate = values.get("texture.estimate")
    check(("texture.marginal" in values) == (estimate is not None), values)
    if estimate is not None:
        check(layers == 5 and estimate == COUNT, f"unexpected forecast {values}")
        step = max(values["texture.marginal"], cost / layers)
        check(cost + step <= 800_000 / fps + 2, f"insufficient headroom {values}")
    if layers == 5 and size == FULL:
        check(estimate == COUNT, f"no six-layer forecast before the take: {values}")
    health = {r["metric"]: r.get("value") for r in rows if r["metric"] in ("show.skipped", "show.late")}
    shed = media.get("shedding") or {}
    counters = (health["show.skipped"], health["show.late"], shed.get("taken", 0))
    check(all(type(n) is int and n >= 0 for n in counters), health)
    slot, = [s for s in media["destinations"] if s["kind"] == "recorder" and s["id"] == 1]
    end = slot["accepted"]
    check(end >= WINDOW and not slot.get("dropped") and not slot.get("repeated"), slot)
    check(not shed.get("step") and not media.get("audio_error"), "degraded show")
    readers = {r["input"]: r for r in media["inputs"] if r["kind"] == "media"}
    check(set(readers) == set(range(PLAYER + 1, PLAYER + COUNT + 1)), readers.keys())
    offsets = []
    for n, reader in sorted(readers.items()):
        check(reader["state"] == "playing" and not reader.get("fault"), (n, reader))
        # position_ms describes the block on the last accepted frame. The
        # readers may prime at different times. Each keeps its own origin.
        offset = round(reader["position_ms"] * fps / 1000) - (end - 1)
        check(end - WINDOW + offset >= 0, (n, end, offset))
        offsets.append(offset)
    return Stage(layers, end, media["frame"] - end, tuple(offsets), counters, cost, estimate)


def judge(raw, timestamps, fps, stages):
    """Check every frame from the first clean run through the last one."""
    check([s.layers for s in stages] == [4, 5, 6], "missing rehearsal stage")
    for previous, current in zip(stages, stages[1:]):
        check(current.accepted >= previous.accepted + WINDOW, "overlapping rehearsals")
        check(current.origin == previous.origin and current.offsets == previous.offsets,
              f"recorder or independent movie clock changed: {previous} to {current}")
        check(current.counters == previous.counters, "show skipped or caught up")
    size = COUNT * CELLS
    check(len(raw) == len(timestamps) * size and len(timestamps) >= stages[-1].accepted,
          f"truncated recording: {len(raw)} bytes, {len(timestamps)} timestamps")
    first, end = stages[0].accepted - WINDOW, stages[-1].accepted
    last = 4
    for i in range(first, end):
        error = (timestamps[i] - timestamps[first]) - (i - first) / fps
        check(abs(error) <= 0.002, f"frame {i} timing drift {error * 1000:.2f} ms")
        count = 0
        for layer, offset in enumerate(stages[0].offsets, 1):
            at = i * size + (layer - 1) * CELLS
            cells = raw[at:at + CELLS]
            if max(cells) < 70:
                continue
            actual = read_header(cells)
            check(actual == (layer, i + offset) and layer == count + 1,
                  f"frame {i} layer {layer} expected {i + offset}, saw {actual}")
            count += 1
        check(last <= count <= last + 1, f"layer count changed from {last} to {count} at {i}")
        for s in stages:
            if s.accepted - WINDOW <= i < s.accepted:
                check(count == s.layers, f"frame {i} displays {count} instead of {s.layers} layers")
        last = count
    return end - first


def movie(path, size, layer):
    # Scale the fixture during generation only. Every decoder in the show
    # opens a distinct native-size movie with a different picture sequence.
    w, h, fps = size
    frames = fps * 32
    raw = b"".join(marker(layer, i) for i in range(frames))
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-filter_threads", "1", "-f", "rawvideo",
                    "-pix_fmt", "rgba", "-s", f"{CELLS}x{COUNT}", "-framerate", str(fps), "-i", "pipe:0",
                    "-vf", f"scale={w}:{h}:flags=neighbor", "-c:v", "hap", "-format", "hap_alpha",
                    "-compressor", "snappy", "-pix_fmt", "rgba", "-threads:v", "2", path],
                   input=raw, check=True, timeout=150)
    data = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v:0",
                                    "-show_entries", "stream=codec_tag_string,width,height,avg_frame_rate,nb_frames",
                                    "-of", "json", path], timeout=20)
    stream, = json.loads(data)["streams"]
    check((stream["codec_tag_string"], stream["width"], stream["height"], Fraction(stream["avg_frame_rate"]),
           int(stream["nb_frames"])) == ("Hap5", w, h, fps, frames), stream)


def fixture(root, size):
    from data_daemon import BIN, read

    w, h, fps = size
    show = root / "rehearsal.freemix"
    read(BIN + "/freemix-cli", "new", show)
    assets = show / "assets"
    assets.mkdir(exist_ok=True)
    path = show / "project.json"
    doc = json.loads(path.read_text())
    p = doc["project"]
    rate = dict(num=fps, den=1)
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims=dict(width=w, height=h), rate=rate)
    p["main_mix"].update(desired_program=dict(value=PLAYER), desired_preview=dict(value=1))
    p["automix"].update(enabled=False)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]

    def add(n, kind):
        p["inputs"].append(dict(row, id=dict(value=n), name=f"Rehearsal {n}", kind=kind))
        p["input_audio_strips"].append(dict(strip, input=dict(value=n), state=dict(strip["state"], muted=True, follow_video=False)))

    add(PLAYER, dict(Scene=dict(scene_id=dict(value=SCENE), audio_source=None)))
    layers = []
    for n in range(1, COUNT + 1):
        name = f"strip-{n}.mov"
        movie(assets / name, size, n)
        add(PLAYER + n, dict(Media=dict(asset_uri=f"asset://{name}", playback=dict(end_action="Hold"))))
        layers.append(dict(id=dict(value=n), source=dict(Input=dict(id=dict(value=PLAYER + n))), name=f"Strip {n}",
                           enabled=n <= 4, geometry=dict(width=w, height=h), opacity=254, z_order=n))
    p["scenes"].append(dict(id=dict(value=SCENE), name="Rehearsal", layers=layers,
                            background=dict(red=0, green=0, blue=0, alpha=255)))
    path.write_text(json.dumps(doc))
    return str(show)


def observe(d, layers, size):
    deadline = time.monotonic() + 10
    while True:
        rows = d.agent("stats.get", {})["rows"]
        texture = [r for r in rows if r["metric"].startswith("texture.")]
        if any(r["metric"] == "texture.sustained" and r.get("value") == layers for r in texture):
            code, data = d.http("GET", "/api/media/status", key="viewer")
            check(code == 200, f"media status HTTP {code}")
            s = stage(layers, size, rows, json.loads(data))
            print(f"MEASURED {layers} layers at frame {s.accepted}, p99 {s.work_us} us, "
                  f"forecast {s.estimate or 'unavailable'}", flush=True)
            return s
        check(time.monotonic() < deadline, f"no {layers}-layer run: {texture}")
        time.sleep(0.35)


def recording(path, size, stages):
    w, h, fps = size
    data = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                                    "stream=width,height,codec_name:frame=best_effort_timestamp_time",
                                    "-of", "json", path], timeout=90)
    report = json.loads(data)
    stream, = report["streams"]
    check((stream["width"], stream["height"], stream["codec_name"]) == (w, h, "ffv1"), stream)
    timestamps = [float(f["best_effort_timestamp_time"]) for f in report["frames"]]
    # Read the centre of each cell. A constant-rate conversion could hide
    # missing or repeated pictures, so keep the original frame boundaries.
    raw = subprocess.check_output(["ffmpeg", "-v", "error", "-nostdin", "-i", path, "-map", "0:v:0",
                                   "-vf", f"scale={CELLS}:{COUNT}:flags=neighbor", "-pix_fmt", "gray",
                                   "-fps_mode", "passthrough", "-f", "rawvideo", "-"], timeout=90)
    return judge(raw, timestamps, fps, stages)


def exercise(size):
    from data_daemon import Daemon, Run

    root = Path(os.environ["FM_WORK"]).resolve() / "texture"
    (root / "out").mkdir(parents=True)
    path = root / "out" / "program.mkv"
    plan = Run(root)
    try:
        show = fixture(root, size)
        d = Daemon(plan, show, "--record-program", str(path), "--record-codec", "ffv1",
                   "--record-on-start", pin_cores=None if size == FULL else 4)
        stages = [observe(d, 4, size)]
        for n in (5, 6):
            # The five-layer observation, including its forecast on the
            # operator run, is complete before the sixth layer can go live.
            d.agent("scenes.setAppearance", dict(scene=str(SCENE), layer=str(n), enabled=True, opacity=254), "edit")
            stages.append(observe(d, n, size))
        d.stop()
        count = recording(whole_film(path), size, stages)
        profile = "1080p60 operator proof" if size == FULL else "384x216 quick check only"
        print(f"PASS {profile}, {count} Program frames, 4 → 5 → 6 independent HAP Alpha layers, "
              f"forecast before sixth layer {stages[1].estimate or 'unavailable'}")
    finally:
        plan.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--1080p60", action="store_true", dest="full",
                        help="require a six-layer forecast followed by six on-time full-size layers")
    exercise(FULL if parser.parse_args().full else QUICK)
