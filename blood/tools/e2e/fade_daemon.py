"""The run behind fade_daemon.sh."""
import json, os, re, secrets, struct, subprocess, sys, time, zlib
from data_daemon import BIN, Daemon
from program_film import whole_film

W, H, RATE, LONG = 640, 360, 30, 60                     # a fade of LONG show frames
OWN = 90                                                # what output 2 takes instead, once it has a length of its own
COLOURS = [(235, 235, 235), (210, 50, 50), (40, 60, 200), (120, 120, 120)]      # four upright bars
RUN = os.environ["FM_WORK"] + "/fade"
BUNDLE, CLIP, LOBBY = RUN + "/show.freemix", RUN + "/program.mkv", RUN + "/lobby.mkv"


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
LATE = []                                               # what is off its time in a recording with repeated pictures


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
    # Only output 1 of a new show has a route, and an output without one shows a black scene.
    p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": "Program", "overlays": "All", "audio": "Master"})
    with open(BUNDLE + "/project.json", "w") as f: json.dump(whole, f)


def pictures(clip):
    """Every recorded picture of `clip`: its time, and the mean colour of the middle of every bar."""
    times = [float(line.split(b",")[0]) for line in run("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time", "-of", "csv=p=0", clip).split()]
    side = W // len(COLOURS)
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", clip, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf",
              "crop=%d:16:0:%d,scale=in_color_matrix=bt709:in_range=limited:flags=accurate_rnd+full_chroma_int+full_chroma_inp,format=rgb24" % (W, H // 2), "-f", "rawvideo", "-")
    size = W * 16 * 3
    need(len(raw) == size * len(times), "%d pictures and %d times in the recording" % (len(raw) // size, len(times)))
    out = []
    for n, at in enumerate(times):
        row = raw[n * size + W * 3 * 8:][:W * 3]        # one line through the middle
        cut = [row[(b * side + side // 4) * 3:(b * side + 3 * side // 4) * 3] for b in range(len(COLOURS))]
        out.append((at, [tuple(sum(c[k::3]) / (len(c) // 3) for k in range(3)) for c in cut]))
    return out


def repeated(recorder):
    """How many pictures the daemon itself says it repeated because the machine was too slow."""
    with open(RUN + "/daemon1.log") as f: said = re.findall(r"recorder %d: could not keep up: (\d+) pictures repeated" % recorder, f.read())
    return sum(map(int, said))


def in_time(ok, excused, held, why):
    """A repeated picture stands for one frame of the show and moves everything after it by that. `excused`: so many
    repeats can be the reason. Anything beyond them is the show's own time, and wrong."""
    need(ok or excused, "%s, more than %d repeated pictures explain" % (why, held))
    if not ok: LATE.append("%s, and the daemon repeated %d pictures" % (why, held))
    return ok


def judge(what, way, live, frames=LONG, held=0):
    """`way` is one fade in the order live to black. Its times count from its live end. `held`: pictures repeated in the recording."""
    level = [p[0][1] / live[0][1] for _, p in way]      # the white bar, 1 is live
    rise = max(b - a for a, b in zip(level, level[1:]))
    need(rise <= .012, "%s: a picture is %.1f%% brighter than the one before it on the way to black; levels %s" % (what, 100 * rise, " ".join("%.2f" % v for v in level)))
    inside = [(t, v, p) for (t, p), v in zip(way, level) if .03 < v < .97]
    need(len(inside) >= .7 * frames, "%s: only %d of about %d pictures lie between live and black; levels %s" % (what, len(inside), frames, " ".join("%.2f" % v for v in level)))
    # Where the fade began is not in the recording: take the start that fits best, then hold every picture to the line.
    seconds = frames / RATE
    began = sum(t - (1 - v) * seconds for t, v, _ in inside) / len(inside)
    far = max(abs(v - (1 - (t - began) / seconds)) for t, v, _ in inside)
    straight = in_time(far <= .04, far <= .04 + held / frames, held, "%s: a picture is %.1f%% of the way off its time" % (what, 100 * far))
    tint = max(abs(got - v * full) for _, v, p in inside for bar, whole in zip(p, live) for got, full in zip(bar, whole))
    need(tint <= 5, "%s: a colour is %.1f codes off its share of the live picture" % (what, tint))
    if straight: print("   %s: %d pictures between live and black, at most %.1f%% off the straight line and %.1f codes off in colour" % (what, len(inside), 100 * far, tint), flush=True)


def cycles(what, all_of, count, held):
    """The way to black and the way back of every fade in a recording, and its live picture."""
    live = all_of[len(all_of) - 5][1]
    need(all(abs(a - b) <= 4 for bar, want in zip(live, COLOURS) for a, b in zip(bar, want)), "%s: the live picture is %r" % (what, live))
    dark = [n for n, (_, p) in enumerate(all_of) if max(max(bar) for bar in p) <= 2]
    lit = [n for n, (_, p) in enumerate(all_of) if p[0][1] >= .985 * live[0][1]]
    out = []
    # The first live picture before a change, and the last one after it. Black lasts a second between them.
    for first, last in zip(lit, lit[1:]):
        rest = [n for n in dark if first < n < last]
        if not rest: continue
        black = all_of[rest[-1]][0] - all_of[rest[0]][0]
        in_time(black >= .8, black >= .8 - held / RATE, held, "%s: the show was not black for a second between two fades" % what)
        middle = (rest[0] + rest[-1]) // 2
        out.append((all_of[first:middle + 1], [(-t, p) for t, p in reversed(all_of[middle:last + 1])]))
    need(len(out) == count, "%s went black %d times, not %d" % (what, len(out), count))
    # Between and beside the fades no picture may dim, or an output left out of the fade was touched.
    dim = [t for t, p in all_of[lit[0]:] if p[0][1] < .985 * live[0][1] and not any(a[0][0] <= t <= -b[0][0] for a, b in out)]
    need(not dim, "%s: %d pictures are dim outside its fades, the first at %.2f s" % (what, len(dim), dim[0] if dim else 0))
    return live, out


def told(d):
    r = d.agent("outputs.routes", {})
    row = next(o for o in r["outputs"] if o["output"] == "2")
    return row["fades"], row.get("fadeFrames"), row["fadePicture"], r["fadeCurve"]


def black_and_back(d, longest):
    for active in (True, False):
        d.agent("switcher.black", {"active": active, "frames": LONG}, "switch"); time.sleep(longest / RATE + 1)


def main():
    new_show()
    d = Daemon(P, BUNDLE, "--record-program", CLIP, "--record-program-2", LOBBY, "--record-output-2", "2", "--record-on-start")
    time.sleep(2)
    # First output 2 is left out, then it fades in a length of its own.
    d.agent("outputs.setFade", {"output": "2", "fades": False}, "edit,switch")
    need(told(d) == (False, None, "program", "linear"), "output 2 is not told as left out: %r" % (told(d),))
    black_and_back(d, LONG)
    d.agent("outputs.setFade", {"output": "2", "fades": True}, "edit,switch")
    d.agent("outputs.setFadeLength", {"output": "2", "frames": OWN}, "edit")
    need(told(d) == (True, OWN, "program", "linear"), "the length of output 2 is not told: %r" % (told(d),))
    black_and_back(d, OWN)
    d.stop()
    count = 0
    for recorder, what, clip, fades in ((1, "Program", CLIP, [LONG, LONG]), (2, "output 2", LOBBY, [OWN])):
        all_of, held = pictures(whole_film(clip)), repeated(recorder)
        live, found = cycles(what, all_of, len(fades), held)
        for frames, (there, back) in zip(fades, found):
            judge("%s to black in %d frames" % (what, frames), there, live, frames, held)
            judge("%s back to live in %d frames" % (what, frames), back, live, frames, held)
        count += len(all_of)
    if LATE:
        print("NO VERDICT: the machine was too busy to judge the time of the fades, all else is right: " + "; ".join(LATE), flush=True)
        sys.exit(75)
    print("PASS an 8-bit show fades to black and back in a straight line, an output left out stays live and one with a length of its own keeps it, "
          "judged from %d recorded pictures" % count, flush=True)


main()
