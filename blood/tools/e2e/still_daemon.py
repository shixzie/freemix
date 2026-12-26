"""The cases of still_daemon.sh. Program shows a coloured movie, a mix of two pictures, and a picture of noise; the vMix function
Snapshot takes stills of it. Each still must be, byte for byte, one picture of the FFV1 recording, and both must name their colours."""
import copy, hashlib, json, os, random, struct, subprocess, sys, time, urllib.parse, urllib.request, zlib

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_restart import check, note, ports

WORK, BIN, FPS, W, H = os.environ["FM_WORK"], os.environ["FM_BIN"], 30, 640, 360
MOVIE, NOISE = 50, 51
STILLS = WORK + "/stills"


def png(path, pixels):
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + pixels[y * W * 3:(y + 1) * W * 3] for y in range(H))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))


def chunks(path):
    data, at, out = open(path, "rb").read(), 8, []
    while at < len(data):
        n = struct.unpack(">I", data[at:at + 4])[0]
        kind, body = data[at + 4:at + 8], data[at + 8:at + 8 + n]
        if struct.unpack(">I", data[at + 8 + n:at + 12 + n])[0] != zlib.crc32(kind + body):
            return []
        out.append((kind.decode(), body))
        at += 12 + n
    return out


def written(name):
    """Waits until the picture is whole."""
    path = STILLS + "/" + name + ".png"
    end = time.time() + 10
    while time.time() < end and not (os.path.exists(path) and chunks(path)[-1:] == [("IEND", b"")]):
        time.sleep(0.02)
    return path


def build(noise):
    bundle = WORK + "/still.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d:d=60" % (W, H, FPS), "-c:v", "libx264", "-preset", "veryfast", "-crf", "10", "-pix_fmt", "yuv420p", bundle + "/assets/movie.mp4"], check=True)
    png(bundle + "/assets/noise.png", noise)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    row, strip = copy.deepcopy(p["inputs"][0]), copy.deepcopy(p["input_audio_strips"][0])
    row.update(id={"value": MOVIE}, name="Movie", kind={"Media": {"asset_uri": "asset://movie.mp4"}})
    strip["input"] = {"value": MOVIE}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["main_mix"] = {"desired_program": {"value": MOVIE}, "desired_preview": {"value": 1}}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Daemon(show.Daemon):
    """show.Daemon with an .mkv recording and the vMix door."""

    def __init__(self, bundle):
        show.BUNDLE = bundle
        self.vmix = ports(1)[0]
        os.makedirs(STILLS)
        self.lossless = WORK + "/lossless.mkv"
        super().__init__("--record-program-2", self.lossless, "--record-codec-2", "ffv1", "--vmix-http-listen", "127.0.0.1:%d" % self.vmix, "--vmix-files", STILLS)
        self.taken = []

    def function(self, name, **parameters):
        q = urllib.request.Request("http://127.0.0.1:%d/api/?%s" % (self.vmix, urllib.parse.urlencode(dict(parameters, Function=name))), headers={"Authorization": "Bearer " + show.OPERATOR})
        with urllib.request.urlopen(q, timeout=10) as r:
            return r.read()

    def agent(self, method, token=None, key=None, **args):
        self.asked = getattr(self, "asked", 0) + 1
        args.update(project=self.project, log=self.log_id, retryKey=key or "still-%d" % self.asked)
        return subprocess.run([BIN + "/freemix-cli", "agent", "call", method, "-", "--control", "127.0.0.1:%d" % self.control, "--project", self.project, "--grant", "record"],
                              input=json.dumps(args), capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=token or show.OPERATOR), timeout=30)

    def still(self, name, door="vmix"):
        """Takes it through one of the three doors and waits for the file."""
        if door == "vmix":
            self.function("Snapshot", Value=name)
        else:
            r = self.cli("still", name, "--json", token=show.OPERATOR) if door == "console" else self.agent("outputs.still", name=name)
            check("%s takes %s" % (door, name), r.returncode == 0 and name + ".png" in r.stdout, r.stderr[-300:] or r.stdout.strip()[:200])
        self.taken.append((name, written(name)))


def rgb(path):
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "format=rgb24", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], capture_output=True, check=True)
    n = W * H * 3
    return [r.stdout[i:i + n] for i in range(0, len(r.stdout) - n + 1, n)]


def main():
    noise = random.Random(16).randbytes(W * H * 3)
    d = Daemon(build(noise))
    add = d.cli("input", "add", str(NOISE), "Noise", "image:asset://noise.png")
    check("the picture of noise is an input", add.returncode == 0, add.stderr[-200:])
    shown = json.loads(subprocess.run([BIN + "/freemix-cli", "agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % d.control], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=show.VIEWER)).stdout)
    d.project, d.log_id = shown["project"], shown["log"]
    time.sleep(3)
    for i in range(9):
        d.still("movie%d" % i, ("vmix", "console", "agent")[i % 3])
        time.sleep(0.37)
    # An input that is not on air: Program goes on with the movie.
    one = d.cli("still", "card", "input:%d" % NOISE, token=show.OPERATOR)
    check("the console takes a still of one input", one.returncode == 0, one.stderr[-300:])
    check("which is that input's picture, byte for byte", rgb(written("card"))[:1] == [noise])
    first = d.agent("outputs.still", key="same-key", name="once")
    written("once")
    again = d.agent("outputs.still", key="same-key", name="once")
    time.sleep(1)
    check("an agent that asks again with its key gets the same answer and no second file", first.returncode == again.returncode == 0
          and not os.path.exists(STILLS + "/once-2.png"), (first.stderr + again.stderr)[-300:])
    conflict = d.agent("outputs.still", key="same-key", name="once", input=str(NOISE))
    check("the same key cannot change Program to an input", conflict.returncode != 0 and "conflict" in conflict.stderr + conflict.stdout, (conflict.stderr + conflict.stdout)[-300:])
    d.function("PreviewInput", Input="Noise")
    d.function("Fade", Duration="3000")
    time.sleep(0.4)
    for i in range(4):
        d.still("fade%d" % i)
        time.sleep(0.3)
    time.sleep(3)
    for i in range(3):
        d.still("noise%d" % i)
        time.sleep(0.2)
    before = open(STILLS + "/movie1.png", "rb").read()
    check("the same name again", d.cli("still", "movie1", token=show.OPERATOR).returncode == 0)
    time.sleep(1)
    check("does not write over the first one", open(STILLS + "/movie1.png", "rb").read() == before and os.path.exists(STILLS + "/movie1-2.png"), sorted(os.listdir(STILLS)))
    files = sorted(os.listdir(STILLS))
    for what, word, r in (("a viewer", "operator", d.cli("still", "no1", token=show.VIEWER)), ("a name with a folder", "plain file name", d.cli("still", "../no2", token=show.OPERATOR)),
                    ("an agent with a viewer's token", "operator", d.agent("outputs.still", token=show.VIEWER, name="no3")), ("an agent's name with a folder", "name", d.agent("outputs.still", name="../no4"))):
        said = (r.stderr + r.stdout).strip()
        check("%s is refused in words" % what, r.returncode != 0 and word in said, said[:300])
    time.sleep(0.5)
    check("and leaves no file", sorted(os.listdir(STILLS)) == files)
    d.p.terminate()
    if not check("the daemon ends", d.p.wait(40) == 0, d.p.returncode) or not os.path.exists(d.lossless):
        print(open(d.log).read()[-2500:], sorted(os.listdir(WORK)))
        return

    recorded = rgb(d.lossless)
    where = {}
    for i, frame in enumerate(recorded):
        where.setdefault(hashlib.sha256(frame).digest(), i)
    note("%d pictures recorded, %d of them different, %.1f MB" % (len(recorded), len(where), os.path.getsize(d.lossless) / 1e6))
    at = []
    for name, path in d.taken:
        still = rgb(path)[0]
        i = where.get(hashlib.sha256(still).digest())
        near = "" if i is not None else "the nearest differs by %d of 255" % min(max(abs(a - b) for a, b in zip(still[::101], f[::101])) for f in recorded)
        check("%s is byte for byte a picture of the recording" % name, i is not None, "picture %d" % i if i is not None else near)
        at.append(i)
    known = [i for i in at if i is not None]
    check("the stills are in the order they were taken", known == sorted(known) and len(set(known)) >= 12, known)
    check("the picture of noise goes through the show unchanged", hashlib.sha256(noise).digest() in where)
    want = {"cICP": bytes([1, 13, 0, 1]), "sRGB": b"\0", "gAMA": struct.pack(">I", 45455)}
    said = [dict(chunks(path)) for _, path in d.taken]
    check("every still names its colours: BT.709 primaries, the sRGB curve, RGB, whole range", all(c.get(k) == v for c in said for k, v in want.items()), {k: said[0].get(k) for k in want})
    kinds = [k for k, _ in chunks(d.taken[0][1])]
    check("before its picture", kinds.index("cICP") < kinds.index("IDAT") > kinds.index("sRGB"), kinds)
    probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "stream=codec_name,pix_fmt,color_range,color_space,color_transfer,color_primaries", "-of", "json", d.lossless], capture_output=True, text=True, check=True).stdout)["streams"][0]
    check("and the recording names the same", probe == dict(codec_name="ffv1", pix_fmt="bgr0", color_range="pc", color_space="gbr", color_transfer="iec61966-2-1", color_primaries="bt709"), probe)


try:
    main()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS still_daemon")
sys.exit(bool(show.FAILED))
