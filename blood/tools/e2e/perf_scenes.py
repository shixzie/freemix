"""The scenarios of perf_show.py, one for each roadmap row. `shape` changes the project and the launch options before
the daemon starts, `ready` waits for what must be loaded, `during` operates the show, `after` reads what is left."""
import base64, glob, hashlib, http.client, json, os, re, socket, struct, subprocess, threading, time
from program_film import film_fault

import perf_media as media

EFFECTS = ["fade", "alpha_fade", "wipe", "vertical_wipe", "slide", "vertical_slide", "zoom", "fly", "fly_rotate", "cube", "cube_zoom", "cross_zoom", "merge"]
SCENES = []


def scene(name, row, **more):
    def keep(shape):
        SCENES.append(dict(more, name=name, row=row, shape=shape))
        return shape
    return keep


def effect(name, *parameters):
    return {"name": name, "parameters": list(parameters)}


def on_air(show, number):
    show.p["main_mix"] = {"desired_program": {"value": number}, "desired_preview": {"value": 10}}


@scene("base", "-")
def base(show):
    """Two files, a recording and an HLS stream."""


def green(show):
    return show.clip("green-%d-%d.mp4" % (min(show.w, 1920) * 9 // 16, show.fps), media.green, (1920, 1080), show.fps)


CHROMA = {"Chroma": {"0": {"red": 16, "green": 192, "blue": 32, "similarity": 70, "smoothness": 40, "spill": 80,
                           "refinement": {"clip_black": 10, "clip_white": 245, "choke": 1, "edge_softness": 1, "despill": {"Green": {"strength": 128}}, "light_wrap": 0, "light_wrap_width": 0}}}}
LUMA = {"Luma": {"0": {"low": 30, "high": 230, "softness": 24, "invert": False}}}


@scene("layers", "IN-020")
def layers(show):
    """A background and ten layers over it: four keyed, six corrected, two turned."""
    show.movie(20, green(show))
    w, h = show.w, show.h
    rows = [{"input": 10}]
    for n in range(10):
        # Five across and two down, overlapping, below the numbered band.
        at = (w * (n % 5) // 6, h // 6 + h * 5 // 12 * (n // 5), w // 3, h // 3)
        row = {"input": 20 if n % 5 in (0, 2) else 11, "at": at, "opacity": 255 if n % 3 else 230}
        if n % 5 in (0, 2):
            row["key"] = CHROMA
        elif n == 4:
            row["key"] = LUMA
        if n % 2:
            row["effects"] = [effect("brightness_contrast", 6, 12), effect("saturation", 15)]
        if n in (3, 8):
            row["turn"] = {"tilt_millidegrees": 4000}
        if n in (1, 6):
            row["crop"] = {"x": w // 8, "y": h // 8, "width": w // 2, "height": h // 2}
        rows.append(row)
    show.add_scene(30, 2, rows)
    show.p["grading"]["layers"] = [{"target": {"scene": {"value": 2}, "layer": {"value": n}}, "source": {"Inline": {"values": {"exposure_millistops": 150, "contrast_milli": 1080, "saturation_milli": 1100,
                                    "temperature_kelvin": 5900, "tint_milli": 0}}}} for n in (3, 5, 9)]
    on_air(show, 30)


@scene("virtualset", "IN-021", during=lambda show, stop: roam(show, stop))
def virtualset(show):
    """Keyed talent with reflection and shadow in a set whose camera keeps moving."""
    show.movie(20, green(show))
    show.add(21, "Desk", {"Image": {"config": {"asset_uri": show.clip("desk-1080.png", media.logo, (1920, 1080))}}})
    w, h = show.w, show.h
    show.add_scene(30, 2, [{"input": 11}, {"input": 10, "at": (w // 16, h // 6, w * 5 // 16, h // 3)}, {"input": 20, "at": (w // 4, h // 6, w // 2, h * 3 // 4), "key": CHROMA}, {"input": 21}])
    poses = [(500, 500, 1000), (350, 450, 1500), (650, 520, 1800)]
    show.p["virtual_sets"] = [{"scene": {"value": 2}, "enabled": True, "camera": 1, "layers": [
        {"layer": {"value": 1}, "role": "Background", "parallax": 600}, {"layer": {"value": 2}, "role": "Background", "parallax": 700},
        {"layer": {"value": 3}, "role": "Talent", "parallax": 850, "reflection": {"floor": 930, "opacity": 300, "fade": 500}, "shadow": {"x": 10, "y": 15, "blur": 12, "opacity": 500}},
        {"layer": {"value": 4}, "role": "Foreground", "parallax": 1000}],
        "presets": [{"id": i + 1, "name": "Pose %d" % (i + 1), "pose": {"x": x, "y": y, "zoom": z}, "move_frames": show.fps * 3, "easing": "Smooth"} for i, (x, y, z) in enumerate(poses)]}]
    on_air(show, 30)


def roam(show, stop):
    n = 1
    while not stop.wait(4):
        n = n % 3 + 1
        show.remote("vset", "camera", 2, n)


GRADE_KEYS = [("grade_exposure", -300, 400), ("grade_gain", 900000, 1200000), ("grade_power", 850000, 1150000), ("grade_lut_mix", 200, 900)]


def look(show):
    """A 33-point cube, a gentle one, so that the numbered band can still be read."""
    n = 33
    rows = ["LUT_3D_SIZE %d" % n] + ["%.6f %.6f %.6f" % ((r / 32) ** 0.95, g / 32, (b / 32) ** 1.05) for b in range(n) for g in range(n) for r in range(n)]
    body = ("\n".join(rows) + "\n").encode()
    name = hashlib.sha256(body).hexdigest()
    os.makedirs(show.bundle + "/assets/luts", exist_ok=True)
    with open(show.bundle + "/assets/luts/%s.cube" % name, "wb") as f:
        f.write(body)
    show.p["grading"]["luts"] = [{"id": 1, "name": "Perf", "kind": "ThreeD", "size": n, "hash": name}]


@scene("grade", "SW-019")
def grade(show):
    """A full-size layer with every step of a grade, four numbers of it moved by eased keys on every frame."""
    look(show)
    keys = lambda low, high: [{"frame": 90 * n, "value": high if n % 2 else low, "easing": "SineInOut"} for n in range(120)]
    show.add_scene(30, 2, [{"input": 10}], animation={"tracks": [{"layer": {"value": 1}, "property": k, "keyframes": keys(low, high)} for k, low, high in GRADE_KEYS]})
    depth = {"wheels": {"lift": {"master": 0, "red": 0, "green": 0, "blue": 0}, "power": {"master": 1000000, "red": 1000000, "green": 1000000, "blue": 1000000},
                        "gain": {"master": 1000000, "red": 1000000, "green": 1000000, "blue": 1000000}, "offset": {"master": 0, "red": 0, "green": 0, "blue": 0}, "saturation": 1100000},
             "curves": {"master": "0,0 4000,3800 10000,10000"}, "hues": {"hue_saturation": "300,200 2100,-200"}, "lut": {"lut": 1, "mix": 1000}}
    show.p["grading"]["layers"] = [{"target": {"scene": {"value": 2}, "layer": {"value": 1}}, "source": {"Inline": {"values": {"exposure_millistops": 100, "contrast_milli": 1050,
                                    "saturation_milli": 1100, "temperature_kelvin": 6200, "tint_milli": 0, "depth": depth}}}}]
    on_air(show, 30)


@scene("gradelinear", "SW-019")
def grade_linear(show):
    """The same in a show that works in linear light."""
    grade(show)
    show.options += ["--linear-video"]


@scene("linear", "SW-019")
def plain_linear(show):
    """`base` in linear light: what is left of `gradelinear` without its grade."""
    show.options += ["--linear-video"]


DELAY_SECONDS = 10


@scene("delay", "IN-022", ready=lambda show: time.sleep(DELAY_SECONDS + 2), after=lambda show: delay_after(show))
def delay(show):
    """An input ten seconds behind, with the memory that takes."""
    n = show.fps * DELAY_SECONDS
    show.p["input_video_delays"] = [{"input": {"value": 10}, "frames": n - 1}]
    show.options += ["--live-delay", "10=%d" % n, "--live-delay-mib", "24000"]


def delay_after(show):
    rows = show.ask("delays.list")
    show.notes.append("delays: " + json.dumps(rows)[:500])


@scene("mixes", "IN-023", ready=lambda show: load_mixes(show), during=lambda show, stop: run_mixes(show, stop))
def mixes(show):
    """Fifteen secondary mixes, each with a keyed graphic, taking transitions and Stingers in turn; one on an output."""
    show.add(21, "Logo", {"Image": {"config": {"asset_uri": show.clip("logo-1080.png", media.logo, (1920, 1080))}}})
    arm(show, 1)
    show.p["secondary_mixes"] = [{"number": n, "name": "Mix %d" % n, "mode": "PreviewProgram", "program": {"Input": {"input": {"value": 10 + n % 2}}}, "preview": {"Input": {"input": {"value": 11 - n % 2}}}} for n in range(2, 17)]
    # Recorder 2 takes mix 2, so that one of them is written and can be looked at.
    show.p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": {"Mix": {"number": 2}}, "overlays": "All", "audio": "Master"})
    show.options += ["--record-program-2", show.dir + "/mix.mkv", "--record-output-2", "2"]


@scene("twomixes", "IN-023", during=lambda show, stop: run_two(show, stop))
def twomixes(show):
    """Two secondary mixes: 2 is recorded and takes transitions, 3 is a source of 2, so both are drawn."""
    show.p["secondary_mixes"] = [{"number": n, "name": "Mix %d" % n, "mode": "PreviewProgram", "program": {"Input": {"input": {"value": 10 + n % 2}}}, "preview": {"Mix": {"number": 3}} if n == 2 else {"Input": {"input": {"value": 10}}}} for n in (2, 3)]
    show.p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": {"Mix": {"number": 2}}, "overlays": "All", "audio": "Master"})
    show.options += ["--record-program-2", show.dir + "/mix.mkv", "--record-output-2", "2"]


def run_two(show, stop):
    show.remote("record", "start", 2, "--wait", "--timeout-ms", "30000")
    n = 0
    while not stop.wait(0.5):
        show.act("switch", "switcher.transition", effect=EFFECTS[n % 13], frames=show.fps, mix=2)
        n += 1


def load_mixes(show):
    show.remote("record", "start", 2, "--wait", "--timeout-ms", "30000")
    for n in range(2, 17):
        show.act("switch", "mixes.setOverlay", mix=n, channel=1, source="21", frames=10)


def run_mixes(show, stop):
    n = 0
    while not stop.wait(0.3):
        mix = n % 15 + 2
        if n % 5 == 4:
            show.act("switch", "switcher.stinger", slot=1, frames=45, mix=mix)
        else:
            show.act("switch", "switcher.transition", effect=EFFECTS[n % 13], frames=show.fps, mix=mix)
        n += 1


@scene("crossfade", "SW-002", during=lambda show, stop: long_fades(show, stop))
def crossfade(show):
    """Crossfades of 40 s. The statistics cover 256 frames, so most samples hold nothing but frames of a fade: the
    middle one less that of `base` is what a fade costs."""


def long_fades(show, stop):
    to = 11
    while not stop.is_set():
        if show.arm(to) and show.act("switch", "switcher.transition", effect="fade", frames=40 * show.fps):
            to = 21 - to
            stop.wait(40)
        stop.wait(0.2)


MOVES = [e for e in EFFECTS if e not in ("fade", "alpha_fade")]


@scene("moves", "SW-002", during=lambda show, stop: long_moves(show, stop))
def moves(show):
    """Transitions other than a fade, one always in progress: each kind for the same share of the time."""


def long_moves(show, stop):
    every = max(4, int(os.environ.get("PERF_SECONDS", "60")) // len(MOVES))
    n, to = 0, 11
    while not stop.is_set():
        if show.arm(to) and show.act("switch", "switcher.transition", effect=MOVES[n % len(MOVES)], frames=every * show.fps):
            to = 21 - to
            n += 1
            stop.wait(every)
        stop.wait(0.1)


@scene("transitions", "SW-002", during=lambda show, stop: every_effect(show, stop))
def transitions(show):
    """Every family in turn, two seconds each, between two moving pictures."""


def every_effect(show, stop):
    n, to = 0, 11
    while not stop.is_set():
        if show.arm(to) and show.act("switch", "switcher.transition", effect=EFFECTS[n % 13], frames=2 * show.fps):
            show.extra["transitions"] = show.extra.get("transitions", 0) + 1
            to = 21 - to
            stop.wait(2.1)
        n += 1


TINTS = ["0x203080", "0x802030", "0x208030", "0x806020", "0x602080", "0x208080", "0x505050", "0xa04010"]


def arm(show, count):
    rows = []
    for n in range(count):
        show.movie(40 + n, show.clip("sting%d-%d.mov" % (n, show.fps), media.stinger, (1920, 1080), show.fps, TINTS[n]), "Hold")
        rows.append({"slot": n + 1, "media_input": {"value": 40 + n}, "preload": True, "cut_point_frames": 22, "audio_policy": "MixWithProgram", "missing_media_fallback": "Cut"})
    show.p["stingers"] = rows


def sting(show, stop, slots):
    n, to, waits = 0, 11, []
    while not stop.is_set():
        slot = slots[n % len(slots)]
        if show.arm(to):
            began = time.time()
            if show.act("switch", "switcher.stinger", slot=slot, frames=45):
                waits.append((time.time() - began) * 1000)
                to = 21 - to
        n += 1
        stop.wait(45 / show.fps + 0.5)
    if waits:
        show.notes.append("stingers: %d played; command to receipt %.0f ms in the middle, %.0f at most" % (len(waits), sorted(waits)[len(waits) // 2], max(waits)))
        rows = show.ask("mixes.list")
        show.notes.append("slots: " + json.dumps((rows or {}).get("stingers"))[:400])


def loaded(show, count):
    """Until every slot says that it is ready, and how long that took."""
    began, states = time.time(), []
    while time.time() < began + 45:
        states = [r.get("readiness") for r in (show.ask("mixes.list") or {}).get("stingers") or []]
        if states.count("ready") >= count:
            break
        time.sleep(0.5)
    show.notes.append("loading %d: %.1f s, %s" % (count, time.time() - began, states))
    if states.count("ready") < count:
        show.extra["why"] = ["%d of %d Stinger slots became ready" % (states.count("ready"), count)]


@scene("stingers", "SW-003", ready=lambda show: loaded(show, 8), during=lambda show, stop: sting(show, stop, list(range(1, 9))))
def stingers(show):
    """Eight loaded slots with alpha and sound, played in turn."""
    arm(show, 8)


@scene("sequences", "IN-010", ready=lambda show: loaded(show, 1), during=lambda show, stop: sting(show, stop, [1]))
def sequences(show):
    """A numbered PNG sequence with alpha as a Stinger, over a slideshow that crossfades and moves."""
    folder = show.clip("seq-1080", media.sequence, (1920, 1080))
    show.add(40, "Sequence", {"Image": {"config": {"asset_uri": folder + "/f_0001.png", "fit": "Fit", "sequence": {"rate": {"num": show.fps, "den": 1}, "gaps": "HoldPrevious", "end": "Once"}}}})
    show.p["stingers"] = [{"slot": 1, "media_input": {"value": 40}, "preload": True, "cut_point_frames": 22, "audio_policy": "Muted", "missing_media_fallback": "Cut"}]
    slides = show.clip("slides-1080", media.slides, (1920, 1080))
    show.p["inputs"] = [r for r in show.p["inputs"] if r["id"]["value"] != 11]
    show.p["input_audio_strips"] = [r for r in show.p["input_audio_strips"] if r["input"]["value"] != 11]
    show.add(11, "Slides", {"Slideshow": {"config": {"source": {"Folder": {"folder": slides}}, "slide_frames": 2 * show.fps, "transition_frames": show.fps, "transition": "Fade", "fit": "Fit",
                                                      "random_order": False, "loop_list": True, "seed": None}}})


@scene("effects", "SW-007")
def effects(show):
    """Interlaced footage through the whole stack: deinterlaced, levels, brightness, saturation, sharpened, flipped, cropped, panned, zoomed, turned and graded."""
    show.movie(20, show.clip("fields-%d.mp4" % show.fps, media.interlaced, (1920, 1080), 30))
    w, h = show.w, show.h
    show.add_scene(30, 2, [{"input": 10}, {"input": 20, "at": (-w // 20, h // 8, w * 11 // 10, h * 7 // 8), "crop": {"x": w // 40, "y": h // 40, "width": w * 19 // 20, "height": h * 19 // 20},
                                           "turn": {"tilt_millidegrees": 1500}, "effects": [effect("deinterlace", 1), effect("levels", 10, 240), effect("brightness_contrast", 5, 10), effect("saturation", 12),
                                                                                            effect("sharpen", 250), effect("flip", 1, 0)]}])
    wheel = lambda r, g, b: {"red": r, "green": g, "blue": b}
    show.p["grading"]["layers"] = [{"target": {"scene": {"value": 2}, "layer": {"value": 2}}, "source": {"Inline": {"values": {"exposure_millistops": 100, "contrast_milli": 1050, "saturation_milli": 1080, "temperature_kelvin": 6000, "tint_milli": 20}}}}]
    on_air(show, 30)


@scene("vertical", "SW-015", portrait=True)
def vertical(show):
    """1080x1920: a landscape source cropped to the middle, a turned one under it and a graphic, recorded and streamed."""
    w, h = show.w, show.h
    show.p["inputs"] = [r for r in show.p["inputs"] if r["id"]["value"] not in (10, 11)]
    show.p["input_audio_strips"] = [r for r in show.p["input_audio_strips"] if r["input"]["value"] not in (10, 11)]
    os.remove("%s/assets/b-1080-%d.mp4" % (show.bundle, show.fps))
    show.movie(10, show.numbered("tall", 10, (1080, 1920)))
    show.movie(11, show.numbered("b", 11, (1920, 1080)))
    show.add(21, "Graphic", {"Image": {"config": {"asset_uri": show.clip("logo-1080.png", media.logo, (1920, 1080))}}})
    show.add_scene(30, 2, [{"input": 10}, {"input": 11, "at": (0, h // 6, w, h * 3 // 8), "crop": {"x": w // 4, "y": 0, "width": w // 2, "height": h}},
                           {"input": 11, "at": (w // 8, h * 9 // 16, w * 3 // 4, h * 3 // 8), "turn": {"rotation": "Deg90"}}, {"input": 21}])
    on_air(show, 30)


@scene("recorders", "OR-002", ready=lambda show: show.remote("record", "start", 2, "--wait", "--timeout-ms", "30000"), during=lambda show, stop: press_disk(show, stop),
       after=lambda show: second_file(show))
def recorders(show):
    """Program in H.264, and another source without overlays in H.265 at 720p to a second place, while the disk is kept busy."""
    show.p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": {"Input": {"input": {"value": 11}}}, "overlays": "Clean", "audio": "Master"})
    show.options += ["--record-program-2", show.dir + "/second.mkv", "--record-output-2", "2", "--record-codec-2", "hevc", "--record-size-2", "1280x720", "--record-bitrate-kbps-2", "3000"]


def press_disk(show, stop):
    """Writes and syncs as fast as the disk takes it."""
    path, block, wrote, began = show.dir + "/pressure", os.urandom(1 << 20) * 16, 0, time.time()
    while not stop.is_set():
        with open(path, "wb") as f:
            for _ in range(64):
                f.write(block)
                f.flush()
                os.fsync(f.fileno())
                wrote += len(block)
                if stop.is_set():
                    break
    show.notes.append("beside the recordings the disk took %.0f MB/s" % (wrote / 1e6 / (time.time() - began)))
    os.remove(path)


def second_file(show):
    show.remote("record", "stop", 2, "--wait", "--timeout-ms", "60000")
    show.errors += [fault for fault in [film_fault(show.dir + "/second.mkv")] if fault]
    got = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries", "stream=codec_name,width,height,nb_read_packets", "-of", "csv=p=0", show.dir + "/second.mkv"],
                         capture_output=True, text=True).stdout.strip()
    show.notes.append("second recording: " + got)
    parts = got.split(",")
    if parts[:3] != ["hevc", "1280", "720"]:
        show.extra["why"] = ["the second recording is " + got]


@scene("replay", "OR-012", ready=lambda show: time.sleep(3), after=lambda show: replay_after(show))
def replay(show):
    """Eight cameras recorded for replay."""
    for n in range(6):
        show.movie(50 + n, "asset://%s-%d-%d.mp4" % ("a" if n % 2 else "b", 2160 if show.w == 3840 else 1080, show.fps))
    cameras = [10, 11] + [50 + n for n in range(6)]
    show.p["replay"].update(sources=[{"value": n} for n in cameras], retention_seconds=30)
    os.makedirs(show.dir + "/exports")
    for n in cameras:
        show.options += ["--allow-replay", str(n)]
    show.options += ["--replay-dir", show.dir + "/replay", "--replay-export-dir", show.dir + "/exports", "--replay-max-mib", "24000"]


def replay_after(show):
    status = show.ask("replay.status")
    media_status = (show.api("/api/media/status") or {}).get("replay")
    held = sum(os.path.getsize(p) for p in glob.glob(show.dir + "/replay/**/*", recursive=True) if os.path.isfile(p)) / 2**30
    show.notes += ["replay: " + json.dumps(status)[:500], "replay media: " + json.dumps(media_status)[:700], "%.1f GiB held" % held]


@scene("sockets", "RC-008", during=lambda show, stop: talk(show, stop))
def sockets(show):
    """As many WebSocket sessions as the daemon takes, four of them sending commands."""


class Session:
    """A control session over WebSocket, with a client written here from RFC 6455."""

    def __init__(self, show, role):
        self.s = socket.create_connection(("127.0.0.1", show.http), 10)
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall(("GET /v1/control HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n"
                        "Sec-WebSocket-Protocol: freemix.control.v1\r\nAuthorization: Bearer %s\r\n\r\n" % (show.http, key, show.tokens[role.upper()])).encode())
        self.f = self.s.makefile("rb")
        self.status = self.f.readline().decode().strip()
        if " 101 " not in self.status + " ":
            raise OSError(self.status)
        while self.f.readline() not in (b"\r\n", b""):
            pass
        self.messages = self.bytes = 0
        self.waits, self.asked, self.ended = [], {}, None
        self.send({"Handshake": {"0": {"protocol": {"major": 2, "minor": int(os.environ["PERF_PROTOCOL_MINOR"])}, "build": "perf", "client_type": "Cli", "desired_role": role, "resume_cursor": None}}})

    def send(self, message):
        data = json.dumps({"Client": {"0": message}}).encode()
        mask, n = os.urandom(4), len(data)
        head = b"\x81" + (bytes([0x80 | n]) if n < 126 else b"\xfe" + struct.pack(">H", n) if n < 65536 else b"\xff" + struct.pack(">Q", n))
        self.s.sendall(head + mask + bytes(b ^ mask[i % 4] for i, b in enumerate(data)))

    def listen(self):
        try:
            while True:
                head = self.f.read(2)
                if len(head) < 2:
                    break
                n = head[1] & 127
                n = struct.unpack(">H", self.f.read(2))[0] if n == 126 else struct.unpack(">Q", self.f.read(8))[0] if n == 127 else n
                data = self.f.read(n)
                if head[0] & 15 == 8:
                    break
                self.messages += 1
                self.bytes += n
                if data[:40].find(b"Heartbeat") >= 0:
                    beat = json.loads(data)["Server"]["0"]["Heartbeat"]["0"]
                    self.send({"HeartbeatAcknowledgement": {"0": {"server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.time() * 1000)}}})
        except (OSError, KeyError, ValueError) as e:
            self.ended = repr(e)
            return
        self.ended = "closed"


def talk(show, stop):
    held, refused = [], ""
    for n in range(64):
        try:
            one = Session(show, "Operator" if n < 4 else "Viewer")
        except OSError as e:
            refused = str(e)
            break
        threading.Thread(target=one.listen, daemon=True).start()
        held.append(one)
        time.sleep(0.1)
    waits, gain = [], 0
    while not stop.wait(0.25):
        gain = (gain + 500) % 6000
        began = time.time()
        show.act("audio", "mixer.gain", input="10", gain_millidb=-gain - 500)
        waits.append((time.time() - began) * 1000)
    alive = [s for s in held if s.ended is None]
    show.notes.append("%d sessions held, the next was told %r; %d lived to the end; %d messages and %.1f MB received; a command, with its reads, took %.0f ms in the middle and %.0f at most" % (
        len(held), refused, len(alive), sum(s.messages for s in held), sum(s.bytes for s in held) / 1e6, sorted(waits)[len(waits) // 2], max(waits)))
    if len(alive) != len(held) or min(s.messages for s in held) < 5:
        show.extra["why"] = ["%d of %d sessions ended early: %s" % (len(held) - len(alive), len(held), [s.ended for s in held if s.ended][:2])]
    for s in held:
        s.s.close()


@scene("livelan", "OR-017", ready=lambda show: time.sleep(12), during=lambda show, stop: view(show, stop))
def livelan(show):
    """Thirty-two viewers of LiveLAN, each fetching every segment as it comes."""
    show.p["live_lan"] = {"enabled": True, "source": None, "max_viewers": 32, "pin": "482915"}
    show.options += ["--live-lan-listen", "127.0.0.1:%d" % show.lan_port]


def view(show, stop):
    lock, seen, faults = threading.Lock(), [], []

    def viewer(number):
        have, cookie = set(), ""

        def ask(method, path, body=None):
            # Each viewer is a host of its own: the server limits the connections of one address.
            c = http.client.HTTPConnection("127.0.0.1", show.lan_port, timeout=10, source_address=("127.0.1.%d" % (number + 1), 0))
            try:
                c.request(method, path, body, {"Cookie": cookie})
                r = c.getresponse()
                data = r.read()
                if r.status not in (200, 204):
                    raise OSError("%s %d" % (path, r.status))
                return data, r
            finally:
                c.close()

        def get(leaf):
            return ask("GET", "/live/" + leaf)[0]

        cookie = ask("POST", "/v1/live/session", "pin=482915")[1].headers["Set-Cookie"].split(";")[0]
        while not stop.wait(0.5):
            try:
                rows = get("index.m3u8").decode().split("\n")
            except (OSError, http.client.HTTPException) as e:
                faults.append(repr(e))
                continue
            pieces = [r for r in rows if r and not r.startswith("#")]
            dates = [r for r in rows if r.startswith("#EXT-X-PROGRAM-DATE-TIME")]
            for i, piece in enumerate(pieces):
                if piece in have:
                    continue
                began = time.time()
                try:
                    size = len(get(piece))
                except (OSError, http.client.HTTPException) as e:
                    faults.append(repr(e))
                    continue
                with lock:
                    seen.append((number, piece, size, time.time() - began, len(have) > 0 and i < len(pieces) - 1))
                have.add(piece)
            target = next((float(r.split(":")[1]) for r in rows if r.startswith("#EXT-X-TARGETDURATION")), 0)
            length = [float(r.split(":")[1].split(",")[0]) for r in rows if r.startswith("#EXTINF")]
            with lock:
                show.extra["playlist"] = (len(pieces), target, sum(length[-3:]), bool(dates))

    began = time.time()
    threads = [threading.Thread(target=viewer, args=(n,), daemon=True) for n in range(32)]
    [t.start() for t in threads]
    [t.join() for t in threads]
    took = time.time() - began
    if seen:
        slow = sorted(s[3] for s in seen)
        count, target, back, dates = show.extra.pop("playlist")
        show.notes.append("viewers %d, %.1f Mbit/s together, %.1f each; a segment arrives in %.0f ms (99%% %.0f); the list holds %d of at most %.0f s, so a player that starts three back is %.1f s behind and the newest is up to %.1f s old; %d faults %s" % (
            len({s[0] for s in seen}), sum(s[2] for s in seen) * 8e-6 / took, sum(s[2] for s in seen) * 8e-6 / took / 32, slow[len(slow) // 2] * 1000, slow[len(slow) * 99 // 100] * 1000, count, target, back + target, target, len(faults), faults[:1]))
    if not seen or len(faults) > 3:
        show.extra["why"] = ["%d viewer faults: %s" % (len(faults), faults[:2])]


@scene("gradelayer", "SW-019")
def grade_layer(show):
    """The scene of `grade` with its keys and its grade left out: a full-size layer alone."""
    show.add_scene(30, 2, [{"input": 10}])
    on_air(show, 30)


@scene("gradelayerlinear", "SW-019")
def grade_layer_linear(show):
    grade_layer(show)
    show.options += ["--linear-video"]


@scene("gradestill", "SW-019")
def grade_still(show):
    """`grade` without keys: the same steps, the same numbers on every frame."""
    grade(show)
    for s in show.p["scenes"]:
        if (s.get("animation") or {}).get("tracks") and any(t["property"] == "grade_exposure" for t in s["animation"]["tracks"]): s["animation"]["tracks"] = []


@scene("gradestilllinear", "SW-019")
def grade_still_linear(show):
    grade_still(show)
    show.options += ["--linear-video"]


@scene("gradefour", "SW-019")
def grade_four(show):
    """Four full-size layers, each with a keyed grade of its own; the upper three let the ones below through."""
    grade(show)
    whole = next(s for s in show.p["scenes"] if s["id"]["value"] == 2)
    first, tracks, look_of = whole["layers"][0], whole["animation"]["tracks"], show.p["grading"]["layers"][0]
    for n in (2, 3, 4):
        row = json.loads(json.dumps(first))
        row.update({"id": {"value": n}, "name": "Layer %d" % n, "z_order": n - 1, "opacity": 200 - 30 * n})
        row["source"] = {"Input": {"id": {"value": 10 + (n - 1) % 2}}}
        whole["layers"].append(row)
        own = json.loads(json.dumps(look_of))
        own["target"]["layer"]["value"] = n
        own["source"]["Inline"]["values"]["exposure_millistops"] = 100 + 40 * n
        show.p["grading"]["layers"].append(own)
        for t in tracks[:4]:
            more = json.loads(json.dumps(t))
            more["layer"]["value"] = n
            tracks.append(more)
