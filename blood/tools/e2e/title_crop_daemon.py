"""The run behind title_crop_daemon.sh. White bars over a black Program. No clock is needed: each picture is judged by the
length of its own first bar, whose crop opens in a straight line."""
import json, os, secrets, signal, subprocess, sys, time
from data_daemon import BIN, Daemon
from program_film import whole_film

ROOT = os.environ["FM_WORK"] + "/crop"
W, H, RATE, TITLE = 640, 360, 30, 40
EVEN, BENT, MIDDLE = "1", "2", "3"
BOX = {EVEN: (40, 60, 500, 40), BENT: (40, 180, 500, 40), MIDDLE: (580, 80, 40, 200)}   # x, y, width, height
IN_MS, OUT_MS, ALL, CUBIC_IN_OUT = 2000, 1000, 10000, 7
SENT = {(EVEN, "CropRight"): [[0, ALL, 0], [IN_MS, 0, 0]], (BENT, "CropLeft"): [[0, ALL, CUBIC_IN_OUT], [IN_MS, 0, 0]],
        (MIDDLE, "CropTop"): [[0, ALL // 2, 0], [IN_MS, 0, 0]], (MIDDLE, "CropBottom"): [[0, ALL // 2, 0], [IN_MS, 0, 0]]}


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


def new_show(bundle):
    """Program is a black colour, so whatever is bright is the title."""
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    with open(bundle + "/project.json") as f: whole = json.load(f)
    p, rate = whole["project"], {"num": RATE, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    next(r for r in p["inputs"] if r["id"]["value"] == 1)["kind"] = "Color"
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    with open(bundle + "/project.json", "w") as f: json.dump(whole, f)


def design(d):
    white, clear = ({"red": v, "green": v, "blue": v, "alpha": v} for v in (255, 0))
    d.agent("designs.create", {"title": str(TITLE), "name": "Bars", "preset": "blank", "width": W, "height": H}, "edit")
    for n, (x, y, w, h) in BOX.items():
        d.agent("designs.putElement", {"title": str(TITLE), "definition": {
            "element": n, "name": "Bar " + n, "x": x, "y": y, "width": w, "height": h, "z": int(n), "visible": True, "opacity": 255,
            "style": {"family": "Sans", "weight": "bold", "size": 20, "color": white, "spacing": 0, "lineHeight": 20, "horizontal": "center",
                      "vertical": "start", "fitMin": 0, "widthPermille": 1000, "maxLines": 0, "ellipsis": ""},
            "content": {"kind": "shape", "shape": "rectangle", "fill": white, "stroke": clear, "strokeWidth": 0, "radius": 0}}}, "edit")
    d.agent("animation.setTitleTimes", {"title": str(TITLE), "inMs": IN_MS, "outMs": OUT_MS, "staggerMs": 0}, "edit")
    d.agent("animation.setTracks", {"owner": "title", "id": str(TITLE),
        "tracks": [{"target": n, "property": name, "keys": keys} for (n, name), keys in SENT.items()]}, "edit")


def saved(d): return {(t["target"], t["property"]): t["keys"] for t in d.agent("animation.tracks", {"owner": "title", "id": str(TITLE)})["tracks"]}


def pictures(clip):
    """For every recorded picture the bright part of each bar along its middle line, as (first, count); None where nothing is."""
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", clip, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "gray", "-"], capture_output=True)
    need(r.returncode == 0 and r.stdout and len(r.stdout) % (W * H) == 0, "ffmpeg: %d bytes, %s" % (len(r.stdout), r.stderr.decode()[-500:]))
    out = []
    for i in range(0, len(r.stdout), W * H):
        row = {}
        for n, (x, y, w, h) in BOX.items():
            line = r.stdout[i + (y + h // 2) * W + x:][:w] if w > h else r.stdout[i + y * W + x + w // 2:i + (y + h) * W:W]
            lit = [at for at, v in enumerate(line) if v > 128]
            need(not lit or lit[-1] - lit[0] + 1 == len(lit), "bar %s has a hole in picture %d" % (n, i // (W * H)))
            row[n] = (lit[0], len(lit)) if lit else None
        out.append(row)
    return out


def judge(seen):
    long, tall = BOX[EVEN][2], BOX[MIDDLE][3]
    share = [row[EVEN][1] / long if row[EVEN] else 0 for row in seen]
    whole = [i for i, t in enumerate(share) if t == 1]
    need(whole, "the title is never whole; the first bar shows at most %.3f of itself" % max(share))
    first, last = whole[0], whole[-1]
    worst, bent, ways = 0, 0, {"in": 0, "out": 0}
    for i, t in enumerate(share):
        if not .1 <= t <= .9: continue
        need(i < first or i > last, "picture %d shows %.3f of the first bar while the title stands" % (i, t))
        ways["in" if i < first else "out"] += 1
        need(seen[i][EVEN][0] == 0, "picture %d: the crop of the right side moved the left one to %d" % (i, seen[i][EVEN][0]))
        at, length = seen[i][BENT] or (long, 0)
        # One pixel of the first bar is up to three of the second, where its curve is steepest.
        off = abs(length - long * cubic_in_out(t))
        need(off <= 5 and (not length or at + length == long), "picture %d, %.3f of the way: the second bar is %d long from %d on, its curve says %.1f" % (i, t, length, at, long * cubic_in_out(t)))
        top, height = seen[i][MIDDLE] or (tall / 2, 0)
        need(abs(height - tall * t) <= 3 and abs(top + height / 2 - tall / 2) <= 1.5, "picture %d, %.3f of the way: the third bar is %d high from %d on" % (i, t, height, top))
        worst, bent = max(worst, off), bent + (abs(cubic_in_out(t) - t) * long > 40)
    # 48 and 24 pictures lie between a tenth and nine tenths; a busy machine may lose some.
    need(ways["in"] >= 30 and ways["out"] >= 12, "only %(in)d pictures of the way in and %(out)d of the way out" % ways)
    need(bent >= 15, "the second bar leaves the straight line in only %d pictures" % bent)
    need(share[-1] == 0, "%.3f of the first bar is left at the end" % share[-1])
    return "%d pictures of the way in and %d of the way out, at most %.1f pixels off the curve" % (ways["in"], ways["out"], worst)


def main():
    os.makedirs(ROOT + "/home")
    bundle, clip = ROOT + "/show.freemix", ROOT + "/program.mkv"
    new_show(bundle)
    d = Daemon(P, bundle, "--record-program", clip, "--record-on-start")
    design(d)
    need(saved(d) == SENT, "the keys read back as %r, not %r" % (saved(d), SENT))
    d.agent("titles.take", {"title": str(TITLE), "titleRevision": d.title(TITLE)["titleRevision"], "channel": 1}, "switch")
    time.sleep(IN_MS / 1000 + 2)
    d.agent("titles.takeOff", {"title": str(TITLE)}, "switch")
    time.sleep(OUT_MS / 1000 + 2)
    d.stop()
    print("PASS the crops of a title follow their keys: " + judge(pictures(whole_film(clip))), flush=True)
    d = Daemon(P, bundle)
    need(saved(d) == SENT, "after a restart the keys are %r, not %r" % (saved(d), SENT))
    d.stop()
    print("PASS after a restart each crop is still two keys with its curve", flush=True)


signal.signal(signal.SIGTERM, lambda *_: sys.exit("  ended from outside"))
try: main()
finally:
    for one in P.daemons:
        if one.child.poll() is None:
            one.child.kill()
            one.child.wait()
