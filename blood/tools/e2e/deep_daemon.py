"""The runs behind deep_daemon.sh. Linux only."""
import collections, glob, json, os, re, signal, socket, subprocess, sys, time, urllib.request
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

DAEMON, WORK, SECONDS = sys.argv[1], sys.argv[2], int(sys.argv[3])
CPUS, CASES = sys.argv[4].split(), sys.argv[5:]
TOKEN, HZ = "operator-" * 5, os.sysconf("SC_CLK_TCK")
ALL = sorted(os.sched_getaffinity(0))


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def status(port):
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % port, headers={"Authorization": "Bearer " + TOKEN})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)


def clip(name, w, h, fps, source):
    """Ten seconds of moving 10-bit picture, repeated without decoding to outlast the run."""
    out = "%s/%s-%dx%d-%d.mkv" % (WORK, name, w, h, fps)
    if not os.path.exists(out):
        cut = out + ".cut.mkv"
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", source % (w, h, fps), "-t", "10", "-vf", "noise=alls=6:allf=t,format=yuv420p10le",
                        "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-color_primaries", "bt709", "-color_trc", "bt709", "-colorspace", "bt709", cut], check=True)
        subprocess.run(["ffmpeg", "-v", "error", "-y", "-stream_loop", str((SECONDS + 40) // 10), "-i", cut, "-c", "copy", out], check=True)
    return out


def layer(number, source, x, y, w, h):
    return {"id": {"value": number}, "name": "Layer %d" % number, "source": {"Input": {"id": {"value": source}}}, "enabled": True,
            "geometry": {"translation_x": x, "translation_y": y, "width": w, "height": h, "rotation": "Deg0", "tilt_millidegrees": 0, "anchor": {"x": 5000, "y": 5000}},
            "crop": None, "mask": None, "key": None, "matte": None, "effects": [], "opacity": 255, "z_order": number}


def title(w, h):
    white, clear = {"red": 255, "green": 255, "blue": 255, "alpha": 255}, {"red": 0, "green": 0, "blue": 0, "alpha": 0}
    style = {"family": "Inter", "weight": "Bold", "size_px": h // 18, "color": white, "letter_spacing_px": 0, "line_height_px": h // 15,
             "horizontal": "Start", "vertical": "Center", "auto_fit_min_px": 0, "width_permille": 1000, "max_lines": 1, "ellipsis": ""}
    box = {"x": w // 10, "y": h * 3 // 4, "width": w // 2, "height": h // 6, "visible": True, "opacity": 255, "style": style}
    plate = dict(box, id={"value": 1}, name="Plate", z_index=0, kind={"Shape": {"shape": "Rectangle", "stroke": clear, "stroke_px": 0, "radius_px": 0,
                                                                               "fill": {"red": 20, "green": 60, "blue": 160, "alpha": 200}}})
    words = dict(box, id={"value": 2}, name="Name", z_index=1, kind={"Text": {"field": {"value": 1}, "runs": []}})
    return {"Title": {"title": {"template_uri": "", "field_revision": 0, "fields": [], "design": {
        "id": 1, "name": "Lower third", "width": w, "height": h, "background": clear, "elements": [plate, words], "fonts": [], "groups": [],
        "fields": [{"id": {"value": 1}, "name": "Name", "value": {"Text": {"value": "Ana Perez"}}, "exposed": True}],
        "animation": {"in_duration_ms": 0, "out_duration_ms": 0, "stagger_ms": 0, "tracks": []}}}}}


def bundle(d, w, h, fps, env):
    subprocess.run([DAEMON, "serve", d + "/s.freemix", "--port", str(free_port()), "--once"], env=env, check=True, stdout=subprocess.DEVNULL, timeout=30)
    path = d + "/s.freemix/project.json"
    with open(path) as f:
        doc = json.load(f)
    p = doc["project"]
    rate = {"num": fps, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": w, "height": h}, rate=rate)
    os.makedirs(d + "/s.freemix/assets", exist_ok=True)
    play = {"trim_in": 0, "trim_out": None, "end_action": "Loop", "end_trigger_lead_frames": 0, "speed_basis_points": 10000, "audio_speed_policy": "Mute",
            "audio_stream": None, "start_frame": 0, "live_edge_offset_frames": None, "idle_completion_refreshes": 0}
    kinds = [{"Scene": {"scene": {"value": 1}}}]
    for name, source in (("a", "testsrc2=s=%dx%d:r=%d"), ("b", "mandelbrot=s=%dx%d:r=%d:maxiter=200")):
        os.link(clip(name, w, h, fps, source), d + "/s.freemix/assets/%s.mkv" % name)
        kinds.append({"Media": {"asset_uri": "asset://%s.mkv" % name, "playback": play}})
    kinds.append(title(w, h))
    for row, kind in zip(p["inputs"], kinds):
        row["kind"] = kind
    ids = [row["id"]["value"] for row in p["inputs"]]
    p["scenes"] = [{"id": {"value": 1}, "name": "Set", "background": {"red": 0, "green": 0, "blue": 0, "alpha": 255}, "animation": p["scenes"][0]["animation"] if p["scenes"] else {"tracks": []},
                    "layers": [layer(1, ids[1], 0, 0, w, h), layer(2, ids[2], w * 5 // 8, h // 16, w // 3, h // 3), layer(3, ids[3], 0, 0, w, h)]}]
    p["virtual_sets"] = [{"scene": {"value": 1}, "enabled": True, "camera": 1,
                          "layers": [{"layer": {"value": n}, "role": r, "parallax": 1000, "corners": None, "reflection": None, "shadow": None} for n, r in ((1, "Background"), (2, "Talent"))],
                          "presets": [{"id": 1, "name": "Wide", "pose": {"x": 500, "y": 500, "zoom": 1200}, "move_frames": 30, "easing": "Smooth"}]}]
    p["grading"]["inputs"] = [{"input": {"value": ids[1]}, "source": {"Inline": {"values": {
        "exposure_millistops": 300, "contrast_milli": 1000, "saturation_milli": 1000, "temperature_kelvin": 6500, "tint_milli": 0}}}}]
    p["logical_outputs"] = [{"slot": 1, "output": p["outputs"][0]["id"] if p["outputs"] else {"value": 1}, "overlays": "All", "audio": "Master",
                             "source": {"MultiView": {"cells": ["Program", "Preview", {"Input": {"input": {"value": ids[1]}}}, {"Input": {"input": {"value": ids[2]}}}]}}}]
    p["main_mix"] = {"desired_program": {"value": ids[0]}, "desired_preview": {"value": ids[2]}}
    with open(path, "w") as f:
        json.dump(doc, f)


def usage(root):
    """{'daemon' | 'decoders' | 'encoders': [CPU seconds, resident MiB, threads]}"""
    rows, out = {}, {k: [0.0, 0.0, 0] for k in ("daemon", "decoders", "encoders")}
    for path in glob.glob("/proc/[0-9]*/stat"):
        try:
            with open(path) as f:
                row = f.read().rsplit(") ", 1)[1].split()
            pid = int(path.split("/")[2])
            with open("/proc/%d/cmdline" % pid) as f:
                words = f.read()
            rows[pid] = (int(row[1]), (int(row[11]) + int(row[12])) / HZ, int(row[21]) * os.sysconf("SC_PAGE_SIZE") / 2**20, int(row[17]), words)
        except (OSError, IndexError):
            pass
    for pid, (_, cpu, rss, threads, words) in rows.items():
        at = pid
        while at in rows and at != root:
            at = rows[at][0]
        if at == root:
            kind = "daemon" if pid == root else "encoders" if "libx264" in words or "libx265" in words else "decoders"
            for i, v in enumerate((cpu, rss, threads)):
                out[kind][i] += v
    return out


def stats_rows(text):
    try:
        return json.loads(text)["rows"]
    except (ValueError, KeyError):
        return []


def tick_words(text):
    """The daemon's own measure of its last ticks"""
    rows = stats_rows(text)
    return ", ".join("%s %s %s" % (r["metric"], r["value"], r["unit"]) for r in rows if r["metric"].startswith(("show.", "frame", "tick", "cpu.show", "cpu.process")) and r["value"] is not None)


def still(path, lead):
    """(frames, frames that repeat the one before) after `lead` frames"""
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "scale=160:90:flags=area,format=gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"],
                         stdout=subprocess.PIPE)
    size, last, frames, same = 160 * 90, None, 0, 0
    while len(row := p.stdout.read(size)) == size:
        frames += 1
        if frames > lead and last is not None:
            same += sum(abs(a - b) > 2 for a, b in zip(row, last)) < 8
        last = row
    p.wait()
    return frames, same


def profile(path, pid):
    """Where the show thread, and the others together, spend their processor time."""
    sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
    import perf_names
    with open("/proc/%d/maps" % pid) as f:
        base = min(int(l.split("-")[0], 16) for l in f if l.rstrip().endswith("/freemixd"))
    names, places = perf_names.Names(DAEMON), {True: collections.Counter(), False: collections.Counter()}
    text = subprocess.run(["perf", "script", "-i", path, "-F", "tid,ip,sym,dso"], capture_output=True, text=True).stdout
    for l in text.splitlines():
        m = re.match(r"\s*(\d+)\s+([0-9a-f]+)\s+(.*?)\s*\((.*)\)", l)
        if m:
            places[int(m[1]) == pid][names.name(int(m[2], 16) - base) if m[4].endswith("/freemixd") else os.path.basename(m[4]) + " " + m[3]] += 1
    for show in (True, False):
        total = sum(places[show].values())
        print("  profile, %s: %.2f cores" % ("the show thread" if show else "all other threads", total / 4990))
        for name, n in places[show].most_common(24):
            print("    %5.1f%% %s" % (100 * n / max(1, total), name[:230]))


def run(w, h, fps, cpus):
    d = "%s/deep-%dx%d-%d-%d" % (WORK, w, h, fps, len(cpus))
    os.makedirs(d + "/home", 0o700)
    os.mkdir(d + "/rec")
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=TOKEN)
    bundle(d, w, h, fps, env)
    port, control, log = free_port(), "127.0.0.1:%d" % free_port(), open(d + "/log", "w")
    p = subprocess.Popen([DAEMON, "serve", d + "/s.freemix", "--port", str(port), "--native-media", "--linear-video", "--record-program", d + "/rec/a.mp4", "--record-depth", "10",
                          "--record-program-2", d + "/rec/wall.mp4", "--record-output-2", "1", "--record-size-2", "640x360", "--record-on-start",
                          "--control-listen", control],
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, preexec_fn=lambda: os.sched_setaffinity(0, cpus))
    first, begin, before, peak, now = None, 0, None, 0, {}
    limit = time.time() + 60
    perf = os.environ.get("DEEP_PERF")
    try:
        while p.poll() is None and time.time() < limit:
            time.sleep(0.2)
            try:
                now = status(port)
            except OSError:
                continue
            taken = [x["accepted"] for x in now["destinations"]]
            # Two seconds to fill the pipes, then the clock runs.
            if first is None and len(taken) == 2 and min(taken) > fps * 2:
                first, begin, before, limit = taken, time.time(), usage(p.pid), time.time() + SECONDS
                if perf:
                    # Every thread; the one named like the process is the show.
                    subprocess.Popen(["perf", "record", "-q", "-F", "499", "-o", perf, "-p", str(p.pid), "--", "sleep", "10"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            peak = max(peak, sum(x[1] for x in usage(p.pid).values()))
        if first is None or p.poll() is not None:
            print("FAILED to run %dx%d@%d: exit %s\n%s\n%s" % (w, h, fps, p.poll(), json.dumps(now)[:1500], open(d + "/log").read()[-2500:]))
            return False
        length, after = time.time() - begin, usage(p.pid)
        taken = [x["accepted"] for x in now["destinations"]]
        pace = subprocess.run([os.path.dirname(DAEMON) + "/freemix-cli", "remote", control, "stats", "--json"], env=dict(env, FREEMIX_CONTROL_TOKEN=TOKEN), capture_output=True, text=True)
        if os.environ.get("DEEP_INPUTS"):
            print("  metrics:", " ".join(sorted(set(re.findall(r'"metric":"([a-z0-9_.]+)"', pace.stdout)))))
            print("  status:", json.dumps({k: v for k, v in now.items() if k not in ("destinations", "displays") and v})[:3500])
        if perf:
            profile(perf, p.pid)
        print("  ticks:", tick_words(pace.stdout) or (pace.stdout + pace.stderr)[:600])
    finally:
        if p.poll() is None:
            p.send_signal(signal.SIGTERM)
        try:
            code = p.wait(60)
        except subprocess.TimeoutExpired:
            p.kill()
            code = "hung"
    text = open(d + "/log").read()
    lost = re.findall(r"(recorder \d+): could not keep up: (\d+) pictures repeated, (\d+) of them silent, (\d+) ticks lost", text)
    probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "stream=codec_name,pix_fmt,width,height", "-of", "json", d + "/rec/a.mp4"],
                                      capture_output=True, text=True).stdout or "{}").get("streams", [{}])[0]
    files = [still(whole_film(d + "/rec/" + n), fps * 2) for n in ("a.mp4", "wall.mp4")]
    cores = {k: (after[k][0] - before[k][0]) / length for k in after}
    linear = {k: v for k, v in (now.get("linear_video") or {}).items() if v}
    print("| %dx%d@%d | %d | %.1f | %.2f / %.2f | %s | %s | %.1f + %.1f + %.1f | %.0f + %.0f + %.0f, peak %.0f | %s %s | %s |" % (
        w, h, fps, len(cpus), length, *[(b - a) / length for a, b in zip(first, taken)], "; ".join("%s: %s repeated, %s silent, %s lost" % x for x in lost) or "none",
        ", ".join("%d of %d" % (same, n) for n, same in files), *[cores[k] for k in ("daemon", "decoders", "encoders")],
        *[after[k][1] for k in ("daemon", "decoders", "encoders")], peak, probe.get("codec_name"), probe.get("pix_fmt"), "exit %s %s" % (code, linear)), flush=True)
    late = [r["value"] for r in stats_rows(pace.stdout) if r["metric"] == "show.skipped"]
    # A MultiView may repeat pictures, but only where the daemon says that it draws fewer.
    shed = now.get("shedding") or {}
    print("  gives way: %s | %s" % (shed or "nothing", "; ".join(re.findall(r"freemixd: (the show (?:is short|has time).*)", text)) or "said nothing"))
    kept = code == 0 and late == [0] and not lost and not files[0][1] and (not files[1][1] or shed.get("taken", 0) > 0) and probe.get("pix_fmt") == "yuv420p10le"
    print("%s %dx%d@%d on %d CPUs" % ("kept" if kept else "NOT KEPT", w, h, fps, len(cpus)), flush=True)
    return kept


with open("/proc/cpuinfo") as f:  # arm64 names only the numbers of the maker and the part
    print((re.search(r"model name\s*: (.*)", f.read()) or [0, os.uname().machine])[1], "| CPUs", len(ALL), "| load before", os.getloadavg())
for case in CASES:  # Before the clock runs.
    w, h, fps = map(int, re.split("[x@]", case))
    clip("a", w, h, fps, "testsrc2=s=%dx%d:r=%d")
    clip("b", w, h, fps, "mandelbrot=s=%dx%d:r=%d:maxiter=200")
    print("control: still pictures in the clip itself, %dx%d@%d: %d of %d" % (w, h, fps, *still(clip("a", w, h, fps, ""), fps * 2)[::-1]), flush=True)
print("| show | CPUs | s | ticks a second, recorder / MultiView | could not keep up | still pictures in the files | cores: daemon + decoders + encoders | MiB: the same | recorded as | end |")
print("|---|---|---|---|---|---|---|---|---|---|", flush=True)
good = True
for case in CASES:
    w, h, fps = map(int, re.split("[x@]", case))
    for count in CPUS:
        good &= run(w, h, fps, ALL if count == "all" else ALL[:int(count)])
print("load after", os.getloadavg())
sys.exit(0 if good else 1)
