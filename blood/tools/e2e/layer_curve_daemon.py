"""The run behind layer_curve_daemon.sh. Three white boxes cross a black scene. The first goes four pixels with every
frame of the show, so each recorded picture says which frame it is; the other two follow curves."""
import json, os, secrets, signal, struct, subprocess, sys, time, zlib
from data_daemon import BIN, Daemon
from program_film import whole_film

ROOT = os.environ["FM_WORK"] + "/curves"
W, H, RATE, SIDE = 640, 360, 30, 16
MARK, EASED, BACK = 1, 2, 3                         # layers, each in a row of its own
ROW = {MARK: 40, EASED: 140, BACK: 240}
LENGTH, START, END = 128, 16, 112                   # frames: of the marker, and of the two moves inside it
FROM, TO = 20, {EASED: 532, BACK: 468}
CUBIC_IN_OUT, BACK_OUT = 7, 15                      # numbers of the curves on the wire


class Plan:
    """What `Daemon` wants to know."""
    RUN, SECRETS = ROOT, {}
    keys = {k: secrets.token_hex(24) for k in ("operator", "viewer", "admin")}
    daemons, said = [], []

    def fail(self, why): sys.exit("  " + why)


P = Plan()


def need(ok, why):
    if not ok: P.fail(why)


def cubic_in_out(t): return 4 * t ** 3 if t < .5 else 1 - 4 * (1 - t) ** 3
def back_out(t): return 1 - 2.25 * (1 - t) ** 3 + 1.25 * (1 - t) ** 2
def line(t): return t


def place(curve, layer, frame):
    """Where the box is `frame` frames after the marker began."""
    return FROM + (TO[layer] - FROM) * curve(min(1., max(0., (frame - START) / (END - START))))


def new_show(bundle):
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    with open(bundle + "/assets/white.png", "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress((b"\0" + b"\xff" * W * 3) * H)) + part(b"IEND", b""))
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": RATE, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    for n, kind in {10: {"Image": {"config": {"asset_uri": "asset://white.png"}}}, 30: {"Scene": {"scene_id": {"value": 2}, "audio_source": None}}}.items():
        p["inputs"].append(dict(json.loads(json.dumps(row)), id={"value": n}, name="Input %d" % n, kind=kind))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": n}))
    layers = [{"id": {"value": n}, "name": "Box %d" % n, "source": {"Input": {"id": {"value": 10}}}, "enabled": True, "z_order": n,
               "geometry": {"translation_x": 0 if n == MARK else FROM, "translation_y": y, "width": SIDE, "height": SIDE}} for n, y in ROW.items()]
    p["scenes"] = [r for r in p["scenes"] if r["id"]["value"] != 2]
    p["scenes"].append({"id": {"value": 2}, "name": "Curves", "background": {"red": 0, "green": 0, "blue": 0, "alpha": 255}, "layers": layers})
    p["main_mix"] = {"desired_program": {"value": 30}, "desired_preview": {"value": 10}}
    p["automix"].update(enabled=False)
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)


def frame_of(d): return json.loads(d.http("GET", "/api/media/status")[1])["frame"]


def saved(d): return {t["target"]: t["keys"] for t in d.agent("animation.tracks", {"owner": "scene", "id": "2"})["tracks"]}


def places(clip, y):
    """The left edge of the box in this row, for every recorded picture. None: there is no whole box."""
    # Grey first: a 4:2:0 picture can only be cut at even lines.
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", clip, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "format=gray,crop=%d:1:0:%d" % (W, y + SIDE // 2), "-f", "rawvideo", "-"], capture_output=True)
    need(r.returncode == 0, "ffmpeg: " + r.stderr.decode()[-500:])
    out = []
    for i in range(len(r.stdout) // W):
        lit = [x for x, v in enumerate(r.stdout[i * W:(i + 1) * W]) if v > 128]
        whole = lit and abs(lit[-1] - lit[0] + 1 - SIDE) <= 2
        out.append((lit[0] + lit[-1] + 1 - SIDE) / 2 if whole else None)
    return out


def main():
    os.makedirs(ROOT + "/home")
    bundle, clip = ROOT + "/show.freemix", ROOT + "/program.mkv"
    new_show(bundle)
    d = Daemon(P, bundle, "--record-program", clip, "--record-on-start")
    # Two runs of freemix-cli must end before the first key, on a busy machine too.
    first = frame_of(d) + 15 * RATE
    sent = {str(MARK): [[first, 0, 0], [first + LENGTH, 4 * LENGTH, 0]],
            str(EASED): [[first + START, FROM, CUBIC_IN_OUT], [first + END, TO[EASED], 0]],
            str(BACK): [[first + START, FROM, BACK_OUT], [first + END, TO[BACK], 0]]}
    d.agent("animation.setTracks", {"owner": "scene", "id": "2", "tracks": [{"target": n, "property": "x", "keys": keys} for n, keys in sent.items()]}, "edit")
    now = frame_of(d)
    need(now < first, "the change arrived at frame %d, after its first key at %d" % (now, first))
    need(saved(d) == sent, "the keys read back as %r, not %r" % (saved(d), sent))
    limit = time.monotonic() + 60
    while frame_of(d) < first + LENGTH + RATE:
        need(time.monotonic() < limit, "the show stands still at frame %d" % frame_of(d))
        time.sleep(.1)
    d.stop()

    marks, eased, back = (places(whole_film(clip), ROW[n]) for n in (MARK, EASED, BACK))
    seen = {}
    for m, e, b in zip(marks, eased, back):
        # The marker stands still before its first key and after its last.
        if m is None or not 4 <= m <= 4 * (LENGTH - 1) or abs(m / 4 - round(m / 4)) > .2: continue
        need(e is not None and b is not None, "a box is missing %d frames after the marker began" % round(m / 4))
        seen[round(m / 4)] = (e, b)
    moving = [f for f in seen if START < f < END]
    need(len(moving) >= 80, "only %d of the %d frames of the move are in the recording" % (len(moving), END - START - 1))
    worst = 0
    for f, (e, b) in sorted(seen.items()):
        for name, at, wanted in (("ease-in-out", e, place(cubic_in_out, EASED, f)), ("Back-Out", b, place(back_out, BACK, f))):
            worst = max(worst, abs(at - wanted))
            need(abs(at - wanted) <= 2, "%s, %d frames after the marker began: the box is at %.1f, the curve at %.1f" % (name, f, at, wanted))
    bent = sum(abs(seen[f][0] - place(line, EASED, f)) > 40 for f in moving)
    need(bent >= 30, "the eased box leaves the straight line in only %d frames" % bent)
    over = max(seen[f][1] for f in moving) - TO[BACK]
    need(over >= 20, "the Back-Out box goes only %.1f pixels past its end" % over)
    print("PASS two boxes follow their curves in %d recorded frames of the move, at most %.1f pixels off; %d frames are over 40 pixels from a straight line" % (len(moving), worst, bent), flush=True)

    d = Daemon(P, bundle)
    need(saved(d) == sent, "after a restart the keys are %r, not %r" % (saved(d), sent))
    d.stop()
    print("PASS after a restart each move is still two keys with its curve", flush=True)


signal.signal(signal.SIGTERM, lambda *_: sys.exit("  ended from outside"))
try: main()
finally:
    for one in P.daemons:
        if one.child.poll() is None:
            one.child.kill()
            one.child.wait()
