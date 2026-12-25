"""The cases of replay_edl.sh. Everything about the list comes from OpenTimelineIO, everything about pictures from FFmpeg."""
import json, os, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import opentimelineio as otio
import replay_export as rx
from url_lib import server

RATES = [(25, 1), (30000, 1001), (30, 1), (50, 1), (60000, 1001)]
CLIP, FADE = 60, 12
check = rx.check


class Daemon(rx.Daemon):
    """Two cameras, both recorded."""

    def launch(self):
        if "--record-direct" in self.args:
            i = self.args.index("--record-direct")
            del self.args[i:i + 2]
        super().launch()


def rate():
    return rx.RATE[0] / rx.RATE[1]


def drop():
    return rx.RATE[1] == 1001


def number(tc):
    return round(otio.opentime.from_timecode(tc, rate()).value)


def label(n):
    return otio.opentime.to_timecode(otio.opentime.RationalTime(n, rate()), rate(), drop_frame=drop())


def gray(args):
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", *args, "-f", "rawvideo", "-"], capture_output=True)
    if r.returncode or r.stderr:
        raise SystemExit("ffmpeg: " + r.stderr.decode()[-800:])
    n = rx.W * rx.H
    return [r.stdout[i:i + n] for i in range(0, len(r.stdout) - n + 1, n)]


def cells(raw):
    """The middle of every cell in both halves of a picture."""
    return [sum(raw[(y * rx.W + i * rx.CELL + 5):(y * rx.W + i * rx.CELL + 11)]) / 6 for y in (45, 135) for i in range(rx.CELLS)]


def rows_of(path):
    if path.endswith(".otio"):
        return timeline_rows(path)
    """What OpenTimelineIO found: file, first frame's timecode number, frames of output, speed, dissolve, markers."""
    track = otio.adapters.read_from_file(path, "cmx_3600", rate=rate()).tracks[0]
    rows, fade = [], 0
    for item in track:
        if isinstance(item, otio.schema.Transition):
            fade = round(item.out_offset.value)
            continue
        if not isinstance(item, otio.schema.Clip):
            raise SystemExit(f"the list has a hole: {item}")
        notes = list(item.metadata["cmx_3600"]["comments"])
        speed = next((e.time_scalar for e in item.effects), 1.0)
        rows.append({
            "file": next(n[13:] for n in notes if n.startswith("SOURCE FILE: ")), "from": round(item.source_range.start_time.value), "frames": round(item.source_range.duration.value),
            # Speeds are rounded to a tenth of a frame a second. Replay has quarters.
            "speed": round(speed * 4) / 4, "off": abs(speed - round(speed * 4) / 4), "fade": fade,
            "at": round(track.range_of_child(item).start_time.value), "markers": [(m.name, m.color) for m in item.markers], "reel": item.metadata["cmx_3600"]["reel"], "notes": notes,
        })
        fade = 0
    return rows


def timeline_rows(path):
    """The same from the OpenTimelineIO file, which its library has to read and find sound."""
    line = otio.adapters.read_from_file(path)
    rows, fade = [], 0
    for item in line.tracks[0]:
        if isinstance(item, otio.schema.Transition):
            fade = round(item.out_offset.value)
            continue
        speed = next((e.time_scalar for e in item.effects), 1.0)
        rows.append({
            "file": item.media_reference.target_url, "from": round(item.source_range.start_time.value), "frames": round(item.source_range.duration.value), "speed": speed, "off": 0,
            "fade": fade, "at": round(line.tracks[0].range_of_child(item).start_time.value), "markers": [(m.name, m.color) for m in item.markers],
            "reel": item.metadata["freemix"]["reel"], "notes": list(item.metadata["freemix"]["notes"]),
        })
        fade = 0
    return rows


def rebuild(d, rows):
    """The reel from the camera files, made by FFmpeg alone."""
    files, inputs, parts = {}, [], []
    fps = "%d/%d" % rx.RATE
    for r in rows:
        if r["file"] not in files:
            path = f"{d.dir}/rec/{r['file']}"
            tag = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream_tags=timecode", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.split()
            files[r["file"]] = number(tag[0].strip(","))
        first, step = r["from"] - files[r["file"]], abs(r["speed"])
        # A dissolve goes on in the clip before, past the end that its row lists.
        k = len(parts)
        more = rows[k + 1]["fade"] if k + 1 < len(rows) else 0
        out = r["frames"] + more
        used = -int(-out * step // 1)
        turn = ",reverse" if r["speed"] < 0 else ""
        inputs += ["-i", f"{d.dir}/rec/{r['file']}"]
        parts.append(f"[{k}:v]trim=start_frame={first}:end_frame={first + used}{turn},settb={rx.RATE[1]}/{rx.RATE[0]},setpts=ceil(N/{step}),fps={fps}:round=down,"
                     f"tpad=stop_mode=clone:stop=4,trim=end_frame={out},setpts=N,fps={fps},format=gray[c{k}]")
    graph, last, length = parts, "c0", rows[0]["frames"]
    for k in range(1, len(rows)):
        if rows[k]["fade"]:
            graph.append(f"[{last}][c{k}]xfade=transition=fade:duration={rows[k]['fade'] / rate():.6f}:offset={length / rate():.6f}[j{k}]")
        else:
            graph.append(f"[{last}][c{k}]concat=n=2:v=1:a=0,settb={rx.RATE[1]}/{rx.RATE[0]},fps={fps}[j{k}]")
        last, length = f"j{k}", length + rows[k]["frames"]
    return gray([*inputs, "-filter_complex", ";".join(graph), "-map", f"[{last}]", "-fps_mode", "passthrough"])


def one(num, den):
    rx.RATE, rx.FPS = (num, den), num / den
    name = f"{num / den:.2f}".replace(".", "_")
    print(f"-- {num}/{den}", flush=True)
    cams = [rx.Camera(c) for c in rx.CAMS]
    d = None
    try:
        time.sleep(3)
        d = Daemon("show" + name)
        m = d.session()
        time.sleep(4 + 5 * CLIP / rate())
        zero, start = number(m["start_timecode"]), 2 * round(rate()) + 1
        for i in range(4):
            at = zero + start + i * CLIP
            r = d.do("replay", "capture-recorded", m["session"], label(at), label(at + CLIP), "--inputs", "101,102", "--name", f"Clip {i + 1}")
            if r.returncode:
                raise SystemExit("no event: " + r.stderr[-300:])
        ids = [e["id"] for e in sorted(d.status()["events"], key=lambda e: e["id"])]
        for i, colour in zip(ids, ("green", "red", "blue", "purple")):
            d.do("replay", "mark", i, f"colour={colour}")
        r = d.do("reel", "create", "Cut list", f"{ids[0]}:101,trim-out={FADE + 3}", f"{ids[1]}:102,dissolve={FADE}", f"{ids[2]}:101,speed=50", f"{ids[3]}:102,speed=50,reverse", f"{ids[0]}:102,speed=75", f"{ids[3]}:101", f"{ids[1]}:101,reverse")
        r = d.do("reel", "export", d.status("reel")["reels"][0]["reel"], "/exports/cut.mp4", "--wait", "--seconds", "200")
        if not check("a reel with a dissolve, slow and reversed clips is exported", r.returncode == 0, d.log if r.returncode else ""):
            return
        check("the daemon ends in order", d.stop() == 0)
        path = f"{d.dir}/out/cut.mp4"
        text = open(path + ".edl").read()
        rows, line = rows_of(path + ".edl"), rows_of(path + ".otio")
        shown = gray(["-i", path, "-map", "0:v:0", "-vf", f"scale={rx.W}:{rx.H}:out_range=tv,format=gray", "-fps_mode", "passthrough"])
        check("the list says how to count", ("FCM: DROP FRAME" in text) == drop())
        check("OpenTimelineIO finds seven clips without a hole, as long as the movie", len(rows) == 7 and sum(r["frames"] for r in rows) == len(shown), f"{[r['frames'] for r in rows]} for {len(shown)}")
        check("it finds the speeds and the dissolve", [r["speed"] for r in rows] == [1, 1, .5, -.5, .75, 1, 1] and [r["fade"] for r in rows] == [0, FADE, 0, 0, 0, 0, 0] and max(r["off"] for r in rows) < .01,
              f"{[r['speed'] for r in rows]}, at most {max(r['off'] for r in rows):.4f} off")
        check("it finds every marker with its colour and text", [r["markers"] for r in rows] == [[(f"EVENT {ids[i]} Clip {i + 1}", c)] for i, c in ((0, "GREEN"), (1, "RED"), (2, "BLUE"), (3, "PURPLE"), (0, "GREEN"), (3, "PURPLE"), (1, "RED"))],
              rows[0]["markers"])
        check("the comments name files and events", all(f"FREEMIX EVENT ID: {ids[i]}" in r["notes"] for r, i in zip(rows, (0, 1, 2, 3, 0, 3, 1))))
        # The CMX reader takes no speed from a row that is as long as its source, so the list says it in words.
        check("the list says in a comment that its last clip runs backwards", ["PLAYS BACKWARDS AT FULL SPEED" in r["notes"] for r in rows] == [False] * 6 + [True])
        same = [{k: v for k, v in r.items() if k not in ("speed", "off", "notes")} for r in line] == [{k: v for k, v in r.items() if k not in ("speed", "off", "notes")} for r in rows]
        check("the OpenTimelineIO file has the same rows, and the last one runs backwards", same and [r["speed"] for r in line] == [1, 1, .5, -.5, .75, 1, -1], [r["speed"] for r in line])
        again = rebuild(d, line)
        worst, wrong = 0, []
        fades = [range(r["at"], r["at"] + r["fade"]) for r in rows if r["fade"]]
        for i, (a, b) in enumerate(zip(shown, again)):
            off = max(abs(x - y) for x, y in zip(cells(a), cells(b)))
            # Where two pictures mix, one step of the mix may lie between the two programs.
            if off > (219 / FADE + 8 if any(i in f for f in fades) else 24):
                wrong.append((i, round(off)))
            worst = max(worst, off)
        check("FFmpeg makes the same reel from the OpenTimelineIO file and the camera files", len(again) == len(shown) and not wrong, f"{len(again)} of {len(shown)} pictures, {len(wrong)} differ {wrong[:12]}, largest difference {worst:.0f} of 255")
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()


def main():
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    del rx.CAMS[103]
    mtx = server(rx.WORK, rx.CONFIG)
    try:
        for r in RATES:
            one(*r)
    finally:
        mtx.kill()
    if rx.FAILED:
        print("failed: " + ", ".join(rx.FAILED))
        raise SystemExit(1)


main()
