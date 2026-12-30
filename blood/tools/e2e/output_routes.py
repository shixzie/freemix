"""SW-012. Judge four separate recordings from one synchronized recorder.

Run output_routes.sh --hour --decklink-ffmpeg /absolute/ffmpeg CARD1 CARD2 CARD3 CARD4.
Start all four recorder channels together when READY appears. Capture at least
one hour of 1080p30, stereo 48 kHz PCM. Preserve timestamps and unity gain.
Then run python3 tools/e2e/output_routes.py --hour A.mov B.mov C.mov D.mov.
For a short rehearsal use --quick on both commands (at least four seconds).

The video clock must advance by one on every picture and agree in every tile.
Allow 2 ms for container timestamps. Pulse onsets must be within 10 ms of
their flash and 1 ms of one another across the run. The project bus sums two
unity paths. Its level must be twice Master's, within 10 percent.
"""
import argparse
import json
import math
import os
import subprocess
import sys
import tempfile
from array import array
from dataclasses import dataclass
from pathlib import Path

FPS = 30
RATE = 48_000
SAMPLE = 6_000  # enough to distinguish the two diagnostic pulses
QUICK = 4
HOUR = 3600
COLS, ROWS = 8, 6
WIDTH, HEIGHT = COLS * 4, ROWS * 4
SIZE = WIDTH * HEIGHT
HALF = SAMPLE // 2
BURST = SAMPLE // 100
LIMIT = SAMPLE // 100
QUIET = 100  # below -50 dBFS
TIMESTAMP_US = 2000

# Each alias uses the same decoder and show clock. The top-right square is
# white only on the whole Program output. Raw grid cells must stay clean.
WALL = (("on", 0, 0), ("preview", 1, 0), ("clean", 0, 1), ("vertical", 1, 1))
TILES = (
    (("on", 0, 0, 4),),
    (("preview", 0, 0, 4),),
    tuple((name, x * 2, y * 2, 2) for name, x, y in WALL),
    tuple((name, x, y, 1) for name, x, y in WALL) +
    (("on", 2, 0, 2), ("clean", 0, 2, 2), ("preview", 2, 2, 2)),
)


def require(ok, why):
    if not ok:
        raise ValueError(why)


def marker(tick):
    """An 18-bit frame counter, its complement, two flash marks and a header."""
    require(0 <= tick < 1 << 18, f"counter outside its range at {tick}")
    bits = [tick >> i & 1 for i in range(18)]
    flash = int(tick % FPS == 0)
    return bytes([1, 1, 0, 1, 0, 0, 0, 0, flash, 0] + bits + [1 - b for b in bits] + [1, flash])


def probes(name, x, y, size):
    # Address the centre of each large square, even two walls deep.
    for i in range(COLS * ROWS):
        row, col = divmod(i, COLS)
        if name == "preview":
            col = COLS - col - 1
        if name == "vertical":
            row = ROWS - row - 1
        yield (y * ROWS + row * size + size // 2) * WIDTH + x * COLS + col * size + size // 2


POINTS = tuple(tuple((t[0], tuple(probes(*t))) for t in layout) for layout in TILES)
TONES = tuple(tuple(complex(math.cos(a), math.sin(a)) for a in
                    (math.tau * hz * n / SAMPLE for n in range(BURST))) for hz in (1000, 1500))


def picture(raw, slot, frame):
    require(len(raw) == SIZE, f"output {slot} frame {frame} truncated")
    tick = None
    for index, (name, positions) in enumerate(POINTS[slot - 1]):
        # Reject ambiguous grey squares. A faded or blended bit is not proof.
        bits = bytes(0 if raw[p] <= 64 else 1 if raw[p] >= 191 else 2 for p in positions)
        if tick is None:
            tick = sum((b == 1) << i for i, b in enumerate(bits[10:28]))
            plain = marker(tick)
            decorated = plain[:7] + b"\1" + plain[8:]
        if bits != (decorated if name == "on" else plain):
            raise ValueError(f"output {slot} frame {frame} tile {index + 1} expected {name} at counter {tick}")
    return tick


@dataclass
class Clock:
    video_us: int | None = None
    audio_us: int | None = None
    frames: int = 0
    samples: int = 0

    def observe(self, kind, pts_us, samples):
        if kind == "video":
            if self.frames == 0:
                self.video_us = pts_us
            expected = self.video_us + round(self.frames * 1_000_000 / FPS)
            self.frames += 1
        else:
            require(kind == "audio" and samples > 0, f"unexpected stream or empty samples at {pts_us}")
            if self.samples == 0:
                self.audio_us = pts_us
            expected = self.audio_us + round(self.samples * 1_000_000 / RATE)
            self.samples += samples
        require(abs(pts_us - expected) <= TIMESTAMP_US,
                f"{kind} timestamp discontinuity, expected {expected} us and received {pts_us}")

    def check(self):
        require(self.frames and self.samples, "both video and stereo audio are required")
        require(abs(self.video_us - self.audio_us) <= TIMESTAMP_US, "different audio and video origins")
        require(abs(self.frames * (RATE // FPS) - self.samples) < RATE // FPS, "audio extent differs by a frame or more")


def pulse(channel, centre, side, audible, where):
    """Measure marker offset and level. Check the quiet time between markers too."""
    if not audible:
        require(max(map(abs, channel), default=0) <= QUIET, f"{where} unexpected sound")
        return None
    if centre < 0 or centre + BURST > len(channel):
        # A recorder may cut into the very first or last pulse. Its timing
        # cannot be measured, but the adjoining quiet span must still be quiet.
        before = channel[:max(centre - LIMIT, 0)]
        after = channel[max(0, centre + BURST + LIMIT):]
        require(max(map(abs, before + after), default=0) <= QUIET, f"{where} sound outside partial pulse")
        return None
    peak = max(map(abs, channel), default=0)
    require(1000 <= peak < 30_000, f"{where} pulse missing or clipped, peak {peak}")
    start = next(i for i, x in enumerate(channel) if abs(x) > peak * 0.25)
    require(abs(start - centre) <= LIMIT, f"{where} sound offset {start - centre} at {SAMPLE} Hz")
    guard = SAMPLE // 500
    outside = channel[:max(start - guard, 0)] + channel[start + BURST + guard:]
    require(max(map(abs, outside), default=0) <= QUIET, f"{where} sound between pulses")
    samples = channel[start:start + BURST]
    tone = abs(sum(x * y for x, y in zip(samples, TONES[side]))) * 2 / BURST
    rms = math.sqrt(sum(x * x for x in samples) * 2 / BURST)
    require(tone > rms * 0.92, f"{where} wrong pilot frequency")
    return start - centre, tone


@dataclass
class Trace:
    first: int
    end: int
    video_us: int
    pulses: dict


def measure(slot, clock, video, audio, lead=0):
    clock.check()
    require(0 <= lead < clock.frames, f"output {slot} no pictures after warmup")
    require(video.seek(0, 2) == clock.frames * SIZE, f"output {slot} video frame count")
    audio_count, remainder = divmod(audio.seek(0, 2), 4)
    require(not remainder and abs(audio_count * (RATE // SAMPLE) - clock.samples) < RATE // SAMPLE,
            f"output {slot} audio sample count")
    video.seek(lead * SIZE)
    first = picture(video.read(SIZE), slot, lead)
    for i in range(lead + 1, clock.frames):
        got = picture(video.read(SIZE), slot, i)
        expected = first + i - lead
        require(got == expected, f"output {slot} frame {i} expected counter {expected} and received {got}")
    marks = {}
    end = first + clock.frames - lead
    shift = round((clock.video_us - clock.audio_us) * SAMPLE / 1_000_000)
    # Include partial windows at both ends to catch leakage in the first
    # and final samples as well as the full seconds in between.
    for second in range(first // FPS, end // FPS + 2):
        centre = (second * FPS - first + lead) * (SAMPLE // FPS) + shift
        start = max(lead * (SAMPLE // FPS), centre - HALF)
        stop = min(audio_count, centre + HALF)
        if start >= stop:
            continue
        audio.seek(start * 4)
        pcm = array("h", audio.read((stop - start) * 4))
        if sys.byteorder != "little":
            pcm.byteswap()
        result = tuple(pulse(pcm[k::2], centre - start, k, slot != 4 and (slot != 2 or k == 1),
                             f"output {slot} second {second} channel {k + 1}") for k in (0, 1))
        if start <= centre and centre + BURST <= stop:
            marks[second] = result
    return Trace(first, end, clock.video_us, marks)


def compare(traces, seconds, independent_start=False):
    require(len(traces) == 4, "exactly four captures are required")
    starts = [t.first for t in traces]
    if not independent_start:
        pts = [t.video_us for t in traces]
        require(max(pts) - min(pts) <= TIMESTAMP_US, "recorder video timestamps disagree at start")
        require(len(set(starts)) == 1, f"connector skew at recording start {starts}")
    common = min(t.end for t in traces) - max(starts)
    require(common >= FPS * seconds, f"only {common} common frames, need {FPS * seconds}")
    shared = sorted(set.intersection(*(set(t.pulses) for t in traces)))
    require(len(shared) >= seconds - 1 and shared[-1] - shared[0] == len(shared) - 1,
            f"only {len(shared)} complete common pulse windows")
    offsets = []
    for s in shared:
        main, follow, bus, _ = (t.pulses[s] for t in traces)
        offsets.extend(p[0] for p in (*main, follow[1], *bus))
        for k in (0, 1):
            ratio = bus[k][1] / main[k][1]
            require(1.8 <= ratio <= 2.2, f"second {s} output 3 bus ratio {ratio:.3f}")
        ratio = follow[1][1] / main[1][1]
        require(0.9 <= ratio <= 1.1, f"second {s} output 2 follow ratio {ratio:.3f}")
    require(max(offsets) - min(offsets) <= SAMPLE // 1000, "pulse drift or connector disagreement beyond 1 ms")
    return dict(common_frames=common, first_counters=starts, pulses=len(shared),
                offset_ms=[round(x * 1000 / SAMPLE, 3) for x in (min(offsets), max(offsets))])


def timing(path, dimensions):
    probe = ["ffprobe", "-v", "error"]
    data = subprocess.check_output([*probe, "-show_streams", "-of", "json", path], timeout=30)
    streams = json.loads(data)["streams"]
    video, = [s for s in streams if s["codec_type"] == "video"]
    audio, = [s for s in streams if s["codec_type"] == "audio"]
    require((video["width"], video["height"]) == dimensions, f"{path} wrong capture size")
    require(audio["channels"] == 2 and int(audio["sample_rate"]) == RATE, f"{path} expected stereo 48 kHz")
    # Decode in presentation order. PTS gaps can be hidden by a constant-rate
    # resample, and the two tracks do not necessarily share an origin.
    clock = Clock()
    entries = "frame=media_type,best_effort_timestamp_time,nb_samples"
    with subprocess.Popen([*probe, "-show_frames", "-show_entries", entries, "-of", "compact", path],
                          stdout=subprocess.PIPE, text=True) as process:
        try:
            for line in process.stdout:
                fields = dict(p.split("=", 1) for p in line.strip().split("|") if "=" in p)
                if fields.get("media_type") in ("video", "audio"):
                    require("best_effort_timestamp_time" in fields, f"{path} missing frame timestamp")
                    pts_us = round(float(fields["best_effort_timestamp_time"]) * 1_000_000)
                    clock.observe(fields["media_type"], pts_us, int(fields.get("nb_samples", 0)))
            require(process.wait() == 0, f"{path} ffprobe failed")
        finally:
            if process.poll() is None:
                process.kill()
    clock.check()
    return clock


def recording(slot, path, dimensions, lead, seconds):
    require(path.is_file(), f"output {slot} missing recording {path}")
    clock = timing(path, dimensions)
    require(clock.frames - lead >= seconds * FPS and clock.samples - lead * (RATE // FPS) >= seconds * RATE,
            f"less than {seconds} seconds of video or audio")
    # One reduced file pair at a time, about 170 MB per hour. Preserve every
    # video frame and use the original clock above to position the pulses.
    with tempfile.TemporaryDirectory(prefix="fm-route-", dir=os.environ.get("FM_WORK")) as tmp:
        pixels, samples = Path(tmp) / "pixels", Path(tmp) / "samples"
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", path,
                        "-map", "0:v:0", "-vf", f"scale={WIDTH}:{HEIGHT}:flags=neighbor,format=gray",
                        "-fps_mode", "passthrough", "-f", "rawvideo", pixels,
                        "-map", "0:a:0", "-ar", str(SAMPLE), "-f", "s16le", samples],
                       check=True, timeout=max(45, 4 * clock.frames / FPS))
        with pixels.open("rb") as v, samples.open("rb") as a:
            return measure(slot, clock, v, a, lead)


def judge(paths, seconds, warmup=None):
    simulated = warmup is not None
    require(len(paths) == 4 and len({p.resolve() for p in paths}) == 4, "supply four separate recordings")
    require(not simulated or seconds == QUICK, "one hour requires synchronized physical captures")
    traces = []
    for slot, path in enumerate(paths, 1):
        try:
            result = recording(slot, path, (320, 180) if simulated else (1920, 1080),
                               warmup[slot] if simulated else 0, seconds)
        except ValueError as exc:
            raise ValueError(f"output {slot} {path.name} {exc}") from exc
        traces.append(result)
    report = compare(traces, seconds, independent_start=simulated)
    report["source"] = "independent stand-ins" if simulated else "synchronized recordings supplied by operator"
    print("PASS SW-012", json.dumps(report, sort_keys=True))
    return report


def duration_options(parser):
    lengths = parser.add_mutually_exclusive_group(required=True)
    lengths.add_argument("--hour", action="store_true", help="require 108000 consecutive 1080p30 frames")
    lengths.add_argument("--quick", action="store_true", help="short four-second rehearsal")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    duration_options(parser)
    parser.add_argument("captures", type=Path, nargs=4, metavar="FILE")
    args = parser.parse_args()
    judge(args.captures, HOUR if args.hour else QUICK)
