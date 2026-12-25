"""The run behind fade_daemon.sh."""
import json, os, secrets, struct, subprocess, sys, time, zlib
from data_daemon import BIN, Daemon

W, H, RATE, LONG = 640, 360, 30, 60                     # a fade of LONG show frames
COLOURS = [(235, 235, 235), (210, 50, 50), (40, 60, 200), (120, 120, 120)]      # four upright bars
RUN = os.environ["FM_WORK"] + "/fade"
BUNDLE, CLIP = RUN + "/show.freemix", RUN + "/program.mkv"


class Plan:
    """What `Daemon` wants to know."""
    RUN, SECRETS = RUN, {}
    keys = {k: secrets.token_hex(24) for k in ("operator", "viewer", "admin")}
    daemons, said = [], []

    def fail(self, why):
        for d in self.daemons:
            if d.child.poll() is None: d.child.kill()
        sys.exit("  " + why)


P = Plan()


def need(ok, why):
    if not ok: P.fail(why)


def run(*words):
    r = subprocess.run(words, stdin=subprocess.DEVNULL, capture_output=True)
    need(r.returncode == 0, "%s: %s" % (words[0], r.stderr.decode()[-500:]))
    return r.stdout


def new_show():
    os.makedirs(RUN + "/home")
    run(BIN + "/freemix-cli", "new", BUNDLE)
    os.makedirs(BUNDLE + "/assets", exist_ok=True)
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    row = b"\0" + b"".join(bytes(c) * (W // len(COLOURS)) for c in COLOURS)
    with open(BUNDLE + "/assets/bars.png", "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(row * H)) + part(b"IEND", b""))
    with open(BUNDLE + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": RATE, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    for one in p["inputs"]: one["kind"] = {"Image": {"config": {"asset_uri": "asset://bars.png"}}}
    with open(BUNDLE + "/project.json", "w") as f: json.dump(whole, f)


def pictures():
    """Every recorded picture: its time, and the mean colour of the middle of every bar."""
    times = [float(line.split(b",")[0]) for line in run("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0", CLIP).split()]
    side = W // len(COLOURS)
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", CLIP, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf",
              "crop=%d:16:0:%d,scale=in_color_matrix=bt709:in_range=limited:flags=accurate_rnd+full_chroma_int+full_chroma_inp,format=rgb24" % (W, H // 2), "-f", "rawvideo", "-")
    size = W * 16 * 3
    need(len(raw) == size * len(times), "%d pictures and %d times in the recording" % (len(raw) // size, len(times)))
    out = []
    for n, at in enumerate(times):
        row = raw[n * size + W * 3 * 8:][:W * 3]        # one line through the middle
        cut = [row[(b * side + side // 4) * 3:(b * side + 3 * side // 4) * 3] for b in range(len(COLOURS))]
        out.append((at, [tuple(sum(c[k::3]) / (len(c) // 3) for k in range(3)) for c in cut]))
    return out


def judge(what, way, live):
    """`way` is one fade in the order live to black. Its times count from its live end."""
    level = [p[0][1] / live[0][1] for _, p in way]      # the white bar, 1 is live
    rise = max(b - a for a, b in zip(level, level[1:]))
    need(rise <= .012, "%s: a picture is %.1f%% brighter than the one before it on the way to black; levels %s" % (what, 100 * rise, " ".join("%.2f" % v for v in level)))
    inside = [(t, v, p) for (t, p), v in zip(way, level) if .03 < v < .97]
    need(len(inside) >= .7 * LONG, "%s: only %d of about %d pictures lie between live and black; levels %s" % (what, len(inside), LONG, " ".join("%.2f" % v for v in level)))
    # Where the fade began is not in the recording: take the start that fits best, then hold every picture to the line.
    seconds = LONG / RATE
    began = sum(t - (1 - v) * seconds for t, v, _ in inside) / len(inside)
    far = max(abs(v - (1 - (t - began) / seconds)) for t, v, _ in inside)
    need(far <= .04, "%s: a picture is %.1f%% of the way off its time" % (what, 100 * far))
    tint = max(abs(got - v * full) for _, v, p in inside for bar, whole in zip(p, live) for got, full in zip(bar, whole))
    need(tint <= 5, "%s: a colour is %.1f codes off its share of the live picture" % (what, tint))
    print("   %s: %d pictures between live and black, at most %.1f%% off the straight line and %.1f codes off in colour" % (what, len(inside), 100 * far, tint), flush=True)


def main():
    new_show()
    d = Daemon(P, BUNDLE, "--record-program", CLIP, "--record-on-start")
    time.sleep(2)
    d.agent("switcher.black", {"active": True, "frames": LONG}, "switch"); time.sleep(LONG / RATE + 1)
    d.agent("switcher.black", {"active": False, "frames": LONG}, "switch"); time.sleep(LONG / RATE + 1)
    d.stop()
    all_of = pictures()
    live = all_of[len(all_of) - 5][1]
    need(all(abs(a - b) <= 4 for bar, want in zip(live, COLOURS) for a, b in zip(bar, want)), "the live picture is %r" % live)
    dark = [n for n, (_, p) in enumerate(all_of) if max(max(bar) for bar in p) <= 2]
    need(dark, "no recorded picture is black")
    # Black lasts a second. The widest gap between live pictures holds both fades; its middle is black.
    lit = [n for n, (_, p) in enumerate(all_of) if p[0][1] >= .985 * live[0][1]]
    # The first live picture before a change, and the last one after it.
    first, last = max(zip(lit, lit[1:]), key=lambda ab: ab[1] - ab[0])
    rest = [n for n in dark if first < n < last]
    need(rest and all_of[rest[-1]][0] - all_of[rest[0]][0] >= .8, "the show was not black for a second between the two fades")
    middle = (rest[0] + rest[-1]) // 2
    judge("to black", all_of[first:middle + 1], live)
    judge("back to live", [(-t, p) for t, p in reversed(all_of[middle:last + 1])], live)
    print("PASS an 8-bit show fades to black and back in a straight line, judged from %d recorded pictures" % len(all_of), flush=True)


main()
