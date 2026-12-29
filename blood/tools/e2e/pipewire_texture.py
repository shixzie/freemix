"""GStreamer → named PipeWire input → FreeMix key/fill → named output → GStreamer.

The judge also runs without any server, device, desktop or build via --self-test.
"""
import collections
import contextlib
import functools
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time

WIDTH, HEIGHT, RATE = 320, 180, 30
SIZE = WIDTH * HEIGHT * 4
SOURCE = "Texture.Show_feed-1"
DECOY = SOURCE.lower()
RENAMED = "Texture.Show_feed-2"
OUTPUT = "Texture.On_air-1"
PERIOD = 10
# Three different straight RGB colors. Premultiplication, an opaque transport,
# a red/blue exchange, cropping and a reversed row order all change the bytes.
COLORS = (bytes((240, 9, 33, 255)), bytes((18, 222, 63, 170)), bytes((30, 57, 213, 85)))
CLEAR = bytes(4)
BAR = bytes((255, 243, 9, 255))
BLACK = bytes((0, 0, 0, 255))
SLATE = BLACK * (WIDTH * HEIGHT)
EMPTY = bytes(SIZE)


def check(ok, why):
    if not ok:
        raise AssertionError(why)


def card(width, height, phase, step):
    """A new source rotates the three colors. A column counts its frames."""
    a, b, c = COLORS[phase:] + COLORS[:phase]
    half, cell = width // 2, width // PERIOD
    top = a * half + b * half
    bottom = c * half + CLEAR * half
    band = BLACK * (step * cell) + BAR * cell + BLACK * ((PERIOD - step - 1) * cell)
    return top * (height // 2) + bottom * (height * 3 // 10) + band * (height // 5)


# At 2:1 the normalized Catmull-Rom weights are exact multiples of 1/256.
# Integrate each constant rectangle, including the negative lobes at a seam.
# Each edge touches a solid region wider than the filter, so clipping and
# renormalizing at a source edge leaves the same coverage.
HALF = (-3, -9, 29, 111, 111, 29, -9, -3)


def before(i, boundary, extent):
    """Coverage on the low side of a boundary, all distances in output pixels."""
    if boundary <= 0:
        return 0
    if boundary >= extent:
        return 256
    return sum(HALF[:max(0, 2 * (boundary - i) + 3)])


@functools.lru_cache(maxsize=512)
def mix(left, top, band, marker):
    # Phase 1 rotates the colors. Transparent pixels contribute zero. Work
    # in premultiplied units until the final straight RGBA byte rounding.
    weights = (left * top, (256 - left) * top, left * (256 - top - band),
               marker * band, (256 - marker) * band)
    colors = (COLORS[1], COLORS[2], COLORS[0], BAR, BLACK)
    coverage = [weight * color[3] for weight, color in zip(weights, colors)]
    alpha = sum(coverage)
    a = min(255, (alpha + 32768) // 65536)
    if a <= 0:
        return CLEAR
    rgb = [sum(color[i] * w for color, w in zip(colors, coverage)) for i in range(3)]
    return bytes([min(255, max(0, (c + alpha // 2) // alpha)) for c in rgb] + [a])


def half_card(step):
    # The 480x360 replacement fits as 240x180 with 40 transparent pixels per side.
    columns = [(before(x, 120, 240), before(x, (step + 1) * 24, 240) - before(x, step * 24, 240))
               for x in range(240)]
    pad = CLEAR * 40
    lines = {}
    picture = []
    for y in range(HEIGHT):
        key = before(y, 90, HEIGHT), 256 - before(y, 144, HEIGHT)
        if key not in lines:
            lines[key] = pad + b"".join(mix(left, *key, marker) for left, marker in columns) + pad
        picture.append(lines[key])
    return b"".join(picture)


@functools.lru_cache(maxsize=2)
def expected(phase):
    # At native size every byte must survive without any filtering.
    return {(half_card(step) if phase else card(WIDTH, HEIGHT, 0, step)): step for step in range(PERIOD)}


def judge(frames, phase):
    reference = expected(phase)
    indices = []
    for frame in frames:
        check(len(frame) == SIZE, ("torn frame", len(frame)))
        number = reference.get(frame)
        if number is None and not indices and frame in (EMPTY, SLATE):
            continue  # Initial blank or the loss slate while reconnecting.
        if number is None:
            raise AssertionError(("unexpected RGBA bytes", indices))
        indices.append(number)
        if len(indices) == 18:
            break
    check(len(indices) == 18, ("too few matching pictures", indices))
    steps = [(b - a) % PERIOD for a, b in zip(indices, indices[1:])]
    check(len(set(indices)) >= 6 and max(steps) <= 3, ("stale or unordered pictures", indices))
    return indices


def judge_loss(frames, retried=None):
    count = 0
    for frame in frames:
        check(len(frame) == SIZE, "partial picture during loss")
        if frame == SLATE:
            count += 1
            if count % 5 == 0 and (retried is None or retried()):
                return
        else:
            check(retried is None and not count and frame in expected(0), "a wrong source appeared during loss")
    raise AssertionError("expected the configured black slate through a connection attempt")


def judge_still(frames, picture, earlier, least):
    """A source that sent `picture` once and is silent since: only what was there before may precede it."""
    count = 0
    for frame in frames:
        check(len(frame) == SIZE, ("torn frame", len(frame)))
        if frame == picture:
            count += 1
        else:
            check(not count, ("a silent source lost its picture after", count, "slate" if frame == SLATE else "another picture"))
            check(frame in earlier, "a picture that nobody sent")
    check(count >= least, ("too few pictures of a silent source", count))
    return count


def self_test():
    """Landmarks from direct two-pass convolution, including the subpixel seams."""
    scaled = half_card(7)
    for x, y, pixel in [(39, 0, CLEAR), (40, 0, COLORS[1]), (159, 45, bytes((18, 216, 68, 164))),
                        (160, 45, bytes((29, 78, 194, 91))), (159, 89, bytes((39, 197, 65, 169))),
                        (207, 143, bytes((17, 16, 1, 17))), (208, 144, bytes((238, 227, 8, 238))),
                        (212, 150, BAR), (279, 179, BLACK), (280, 179, CLEAR)]:
        start = (y * WIDTH + x) * 4
        check(scaled[start:start+4] == pixel, ("wrong resize", x, y))
    for phase in (0, 1):
        ref = list(expected(phase))
        check(judge([EMPTY, SLATE] + ref * 2, phase)[:10] == list(range(PERIOD)), "wrong order")
        wrong = bytearray(ref[1])
        wrong[3::4] = b"\xff" * (WIDTH * HEIGHT)
        shaped = bytearray(ref[1])
        at = (20 * WIDTH + (70 if phase else 240)) * 4
        for n in range(at, at + 3):
            shaped[n] = shaped[n] * shaped[at + 3] // 255
        for bad in ([ref[0]] * 20, ref[::-1] * 2, [ref[0], bytes(wrong)] + ref * 2,
                    [bytes(shaped)] + ref * 2, [ref[0][:-1]], [card(WIDTH, HEIGHT, 2, 0)] + ref * 2):
            try:
                judge(bad, phase)
            except AssertionError:
                continue
            raise AssertionError("a stale, reversed, opaque, premultiplied, short or wrong-source stream passed")
    original = card(WIDTH, HEIGHT, 0, 7)
    judge_loss([original] + [SLATE] * 5)
    attempts = iter([False, True])
    judge_loss([SLATE] * 10, lambda: next(attempts))
    for bad in ([SLATE] * 4, [SLATE] * 4 + [original] + [SLATE] * 5, [EMPTY] * 5):
        try:
            judge_loss(bad, lambda: True)
        except AssertionError:
            continue
        raise AssertionError("a wrong picture or short slate passed during a rename")
    check(judge_still([EMPTY, SLATE] + [original] * 9, original, (EMPTY, SLATE), 9) == 9, "still count")
    for bad in ([original] * 9 + [SLATE], [original] * 8, [card(WIDTH, HEIGHT, 0, 1)] + [original] * 9,
                [original] * 9 + [EMPTY] + [original] * 9, [original[:-1]] * 9):
        try:
            judge_still(bad, original, (EMPTY, SLATE), 9)
        except AssertionError:
            continue
        raise AssertionError("a lost, short, foreign, blinking or torn still picture passed")
    print("PASS synthetic RGBA judge, including bad streams")


def until(what, read, seconds=15):
    end = time.monotonic() + seconds
    while True:
        result = read()
        if result:
            return result
        if time.monotonic() >= end:
            raise AssertionError("timed out waiting for " + what)
        time.sleep(0.1)


def desktop_nodes(desktop):
    text = subprocess.check_output([desktop, "nodes"], timeout=4, text=True)
    return [json.loads(line) for line in text.splitlines() if line.strip()]


def discovered(desktop, name):
    """Require both FreeMix and an independent registry reader to agree."""
    candidates = [r for r in desktop_nodes(desktop) if r["name"] == name]
    if not candidates:
        return None
    check(len(candidates) == 1, ("ambiguous node", name, candidates))
    node = candidates[0]
    check(node["class"].startswith("Video/Source") and node["serial"], node)
    dump = json.loads(subprocess.check_output(["pw-dump"], timeout=4))
    props = ((item.get("info") or {}).get("props") or {} for item in dump if item["type"].endswith(":Node"))
    matches = [row for row in props if row.get("node.name") == name]
    if not matches:
        return None
    check(len(matches) == 1 and str(matches[0]["object.serial"]) == node["serial"], ("registry mismatch", name))
    if name != OUTPUT:
        check(node["description"] == matches[0].get("node.description") == SOURCE,
              ("test sources must have the same description", node))
    return node["serial"]


def close_peer(peer):
    if peer.poll() is None:
        peer.kill()
    peer.wait(timeout=4)


def crash(peer):
    check(peer.poll() is None, ("peer already exited", peer.returncode))
    peer.kill()
    check(peer.wait(timeout=4) == -signal.SIGKILL, "peer did not die by SIGKILL")


def gst(stack, root, label, args, capture=False):
    with (root / f"texture-{label}.log").open("wb") as log:
        peer = subprocess.Popen(["gst-launch-1.0", "-q", *args], stdin=subprocess.DEVNULL, stderr=log,
                                stdout=subprocess.PIPE if capture else subprocess.DEVNULL)
    stack.callback(close_peer, peer)
    return peer


def producer(stack, root, name, phase):
    width, height = (480, 360) if phase == 1 else (WIDTH, HEIGHT)
    directory = root / f"source-{phase}-{name}"
    directory.mkdir()
    for n in range(PERIOD):
        (directory / f"{n}.rgba").write_bytes(card(width, height, phase, n))
    return gst(stack, root, f"producer-{phase}-{name}", [
        "multifilesrc", "location=" + str(directory / "%d.rgba"), "loop=true", "start-index=0", f"stop-index={PERIOD - 1}",
        f"caps=video/x-raw,format=RGBA,width={width},height={height},framerate={RATE}/1",
        "!", "identity", "sleep-time=33333", "!", "pipewiresink", "mode=provide",
        f"stream-properties=p,media.type=Video,media.class=Video/Source,node.name={name},node.description={SOURCE}",
    ])


class Still:
    """Sends only the pictures it is told to, like a desktop that sends on change. Its node stays in between."""
    def __init__(self, stack, root, name):
        self.name = name
        with (root / "texture-still.log").open("wb") as log:
            self.peer = subprocess.Popen(["gst-launch-1.0", "-q", "fdsrc", "fd=0", "!", "rawvideoparse", f"width={WIDTH}", f"height={HEIGHT}",
                "format=rgba", f"framerate={RATE}/1", "!", "pipewiresink", "mode=provide", "sync=false",
                f"stream-properties=p,media.type=Video,media.class=Video/Source,node.name={name},node.description={SOURCE}"],
                stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=log)
        stack.callback(close_peer, self.peer)

    def send(self, picture):
        self.peer.stdin.write(picture)
        self.peer.stdin.flush()

    def linked(self):
        """Whether a reader is connected: before that a picture goes nowhere."""
        rows = json.loads(subprocess.check_output(["pw-dump"], timeout=4))
        infos = [(row, row.get("info") or {}) for row in rows]
        ours = {row["id"] for row, info in infos if row["type"].endswith(":Node") and (info.get("props") or {}).get("node.name") == self.name}
        return any(row["type"].endswith(":Link") and info.get("output-node-id") in ours and info.get("state") == "active" for row, info in infos)


class Consumer:
    """Always drain whole frames. Retain a bounded tail while the CLI polls."""
    def __init__(self, stack, root, label):
        self.peer = gst(stack, root, label, [
            "pipewiresrc", f"target-object={OUTPUT}", "stream-properties=p,media.type=Video",
            "!", f"video/x-raw,format=RGBA,width={WIDTH},height={HEIGHT}", "!", "fdsink", "fd=1", "sync=false",
        ], capture=True)
        self.frames = collections.deque(maxlen=24)
        self.reader = threading.Thread(target=self._drain, daemon=True)
        self.reader.start()

    def _drain(self):
        with self.peer.stdout as stream:
            while frame := stream.read(SIZE):
                self.frames.append(frame)

    def read(self, seconds=8):
        self.frames.clear()
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            if self.frames:
                yield self.frames.popleft()
            else:
                check(self.reader.is_alive(), ("GStreamer reader ended", self.peer.poll()))
                time.sleep(0.004)


def media(daemon):
    code, raw = daemon.http("GET", "/api/media/status")
    check(code == 200, ("media status", code))
    return json.loads(raw)


def verify_transport(daemon):
    rows = [entry["device"] for entry in media(daemon)["device_ports"]]
    check(sorted(row["kind"] for row in rows) == ["device_input", "device_output"], rows)
    for row in rows:
        check(row["state"] == "running" and row.get("transport") == "pipewire_shm", row)
        check(SOURCE not in str(row) and OUTPUT not in str(row), "node name leaked into device status")


def input_port(daemon):
    rows = [row["device"] for row in media(daemon)["device_ports"] if row["device"]["kind"] == "device_input"]
    check(len(rows) == 1, rows)
    return rows[0]


def counters(daemon):
    rows = {r["metric"]: r.get("value") for r in daemon.agent("stats.get", {})["rows"]}
    state = media(daemon)
    check(isinstance(rows.get("show.late"), int) and isinstance(rows.get("show.skipped"), int), "missing show timing")
    return state["frame"], rows["show.late"], rows["show.skipped"]


def prepare(root):
    from data_daemon import BIN, read
    bundle = root / "share.freemix"
    read(BIN + "/freemix-cli", "new", bundle, "--video", f"{WIDTH}x{HEIGHT}@{RATE}/1")
    path = bundle / "project.json"
    doc = json.loads(path.read_text())
    show = doc["project"]
    camera = show["inputs"][0]
    camera["kind"] = dict(Device=dict(stable_key="share", capture=dict(
        width=WIDTH, height=HEIGHT, frame_rate=show["settings"]["frame_rate"], loss_slate=True)))
    path.write_text(json.dumps(doc))
    return str(bundle), camera["id"]["value"]


def silent_source(stack, root, desktop, d, camera, reader):
    """One picture and then silence for longer than every limit of the helper and the daemon."""
    one, two, three = (card(WIDTH, HEIGHT, 0, step) for step in (2, 5, 8))
    still = Still(stack, root, SOURCE)
    still.send(card(WIDTH, HEIGHT, 0, 0))  # GStreamer makes the node with the first picture, which may go nowhere.
    until("still producer", lambda: discovered(desktop, SOURCE))
    until("link of the still producer", still.linked, 20)
    still.send(one)
    began = card(WIDTH, HEIGHT, 0, 0)
    until("first still picture", lambda: one in reader.read(1), 8)
    before = input_port(d)
    count = judge_still(reader.read(12), one, (EMPTY, SLATE, began), 100)
    after = input_port(d)
    check(after["state"] == "running" and after["retries"] == before["retries"], ("a silent source was restarted", before, after))
    print("PASS a silent source keeps its picture and its connection for 12 s", count, "pictures")
    still.send(two)
    until("second still picture", lambda: two in reader.read(1), 4)
    judge_still(reader.read(3), two, (one,), 30)
    d.agent("inputs.pause", {"input": str(camera), "paused": True}, "edit,switch")
    time.sleep(0.5)
    still.send(three)
    judge_still(reader.read(2), two, (two,), 20)
    d.agent("inputs.pause", {"input": str(camera), "paused": False}, "edit,switch")
    until("the picture sent during the pause", lambda: three in reader.read(1), 4)
    judge_still(reader.read(2), three, (two,), 20)
    print("PASS a resumed input shows the picture that a silent source sent during the pause")
    crash(still.peer)
    gone = time.monotonic()
    until("slate after the still producer went", lambda: SLATE in reader.read(0.2), 3)
    print("PASS a still source whose node goes is lost in %.1f s" % (time.monotonic() - gone))
    until("removal of the still producer", lambda: all(r["name"] != SOURCE for r in desktop_nodes(desktop)))


def exercise():
    from data_daemon import BIN, Run, Daemon
    root = Path(os.environ["FM_WORK"]).resolve()
    check(Path(os.environ["XDG_RUNTIME_DIR"]).resolve() == root / "run" and
          "PIPEWIRE_REMOTE" not in os.environ and "PIPEWIRE_RUNTIME_DIR" not in os.environ,
          "run pipewire_texture.sh in its private session")
    desktop = str(Path(BIN).resolve() / "freemix-desktop")
    show, camera = prepare(root)
    run = Run(root)
    with contextlib.ExitStack() as stack:
        stack.callback(run.close)
        decoy = producer(stack, root, DECOY, 2)
        until("same-description decoy", lambda: discovered(desktop, DECOY))
        source = producer(stack, root, SOURCE, 0)
        original = until("original producer", lambda: discovered(desktop, SOURCE))
        mode = f"{WIDTH}x{HEIGHT}@{RATE}:rgba:alpha=straight"
        d = Daemon(run, show, "--device-adapter", "pw=" + desktop, "--allow-capture", str(camera),
                   "--device-input", f"{camera}=pw/pipewire/{SOURCE},{mode}",
                   "--device-output", f"1=pw/pipewire/{OUTPUT},{mode},graphic:{camera}",
                   extra={"XDG_RUNTIME_DIR": os.environ["XDG_RUNTIME_DIR"]}, pin_cores=0, wait=20)
        until("named output", lambda: discovered(desktop, OUTPUT))
        reader = Consumer(stack, root, "first")
        print("PASS moving straight RGBA through two bridges", judge(reader.read(), 0))
        verify_transport(d)
        before = counters(d)
        retries = input_port(d)["retries"]
        crash(source)
        until("producer removal", lambda: all(r["name"] != SOURCE for r in desktop_nodes(desktop)))
        until("bridge retry", lambda: input_port(d)["retries"] > retries)
        judge_loss(reader.read(15))
        check(decoy.poll() is None and discovered(desktop, DECOY), "lost the decoy")
        print("PASS absent source goes blank despite another node with the same description")

        # Same pictures and description, different node.name. Keep it alive
        # through a whole retry so the absence of a match is observable.
        renamed = producer(stack, root, RENAMED, 0)
        wrong = until("renamed producer", lambda: discovered(desktop, RENAMED))
        check(wrong != original, ("expected a new serial", wrong))
        retries = input_port(d)["retries"]
        judge_loss(reader.read(15), lambda: input_port(d)["retries"] > retries)
        check(renamed.poll() is None and discovered(desktop, RENAMED) == wrong, "renamed peer disappeared")
        print("PASS the grant stays dark across a retry after a producer rename")
        crash(renamed)
        until("renamed producer removal", lambda: all(r["name"] != RENAMED for r in desktop_nodes(desktop)))

        source = producer(stack, root, SOURCE, 1)
        replacement = until("replacement producer", lambda: discovered(desktop, SOURCE))
        check(replacement not in (original, wrong), ("old serial", replacement))
        print("PASS a new serial and size on the same name", judge(reader.read(15), 1))
        crash(reader.peer)
        until("output after reader crash", lambda: discovered(desktop, OUTPUT))
        reopened = Consumer(stack, root, "second")
        print("PASS another consumer after SIGKILL", judge(reopened.read(15), 1))
        check(source.poll() is None and input_port(d)["state"] == "running", "lost the replacement")
        verify_transport(d)
        after = counters(d)
        check(after[0] > before[0] + RATE and after[1:] == before[1:], ("show frame, late, skipped", before, after))
        print("PASS no skipped or late frames across both peer crashes", after[0] - before[0], "show frames")
        crash(source)
        until("replacement removal", lambda: all(r["name"] != SOURCE for r in desktop_nodes(desktop)))
        judge_loss(frame for frame in reopened.read(15) if frame not in expected(1))
        silent_source(stack, root, desktop, d, camera, reopened)
        d.stop()
        until("output withdrawal", lambda: all(r["name"] != OUTPUT for r in desktop_nodes(desktop)), 5)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        self_test()
    elif len(sys.argv) == 1:
        signal.signal(signal.SIGTERM, lambda sig, frame: sys.exit(128 + sig))
        exercise()
    else:
        sys.exit("usage: pipewire_texture.py [--self-test]")
