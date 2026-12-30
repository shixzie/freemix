"""The two runs of delay_load.sh: one numbered 1080p30 movie on Program, without and with 30 s of delay."""
import json, os, re, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import picture, read_pictures
from schedule_restart import check, note

WORK, BIN, FPS = os.environ["FM_WORK"], os.environ["FM_BIN"], 30
MOVIE, FRAMES, WINDOW = 50, 3000, 901


def build(name, asset):
    bundle = WORK + "/" + name + ".freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    os.link(asset, bundle + "/assets/movie.mp4")
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": 1920, "height": 1080}, rate={"num": FPS, "den": 1})
    row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    row.update(id={"value": MOVIE}, name="Movie", kind={"Media": {"asset_uri": "asset://movie.mp4"}})
    strip["input"] = {"value": MOVIE}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


def rss(d):
    with open("/proc/%d/status" % d.p.pid) as f:
        return int(re.search(r"VmRSS:\s+(\d+)", f.read()).group(1)) * 1024


def stats(d):
    r = d.cli("stats", "--json")
    if r.returncode:
        raise RuntimeError(r.stderr)
    rows = {}

    def walk(v):
        if isinstance(v, dict):
            if "metric" in v and "subject" not in v:
                rows.setdefault(v["metric"], v.get("value"))
            for x in v.values():
                walk(x)
        elif isinstance(v, list):
            for x in v:
                walk(x)
    walk(json.loads(r.stdout))
    return rows


def run(name, movie, *more):
    show.BUNDLE = build(name, movie)
    d = show.Daemon(*more)
    for words in (["playlist", "set", "off", "1:%d:9000:cut" % MOVIE], ["playlist", "start"]):
        r = d.cli(*words)
        check("%s: %s" % (name, " ".join(words)), r.returncode == 0, r.stderr.strip()[:200])
    time.sleep(5)
    first, small = stats(d), rss(d)
    if more:
        # The whole window fills while it is measured.
        time.sleep(31)
        r = d.cli("input", "delay", str(MOVIE), "900")
        check("30 s of delay at 1080p30", r.returncode == 0, r.stderr.strip()[:200])
        time.sleep(24)
        lane = json.loads(d.cli("live-delay", "status", "--json").stdout)["lanes"][0]
        note("history: used %d of %d MiB, behind %d ms, underruns %d, repeats %d" % (lane["used_bytes"] >> 20, lane["reserved_bytes"] >> 20, lane["behind_ms"], lane["underruns"], lane["repeats"]))
        check("the history is full and within its estimate", lane["edge"] - lane["oldest"] == WINDOW and lane["used_bytes"] <= lane["reserved_bytes"] and rss(d) - small <= lane["reserved_bytes"],
              "the process grew by %d MiB" % ((rss(d) - small) >> 20))
        check("30 s behind", lane["behind_ms"] == 30000 and lane["underruns"] == 0)
    else:
        time.sleep(55)
    last, big = stats(d), rss(d)
    d.p.terminate()
    check("%s: the daemon ends" % name, d.p.wait(60) == 0, d.p.returncode)
    late, skipped = last["show.late"] - first["show.late"], last["show.skipped"] - first["show.skipped"]
    note("%s: work p50 %.1f ms, p99 %.1f ms, max %.1f ms of %.1f; late %d, skipped %d; resident %d MiB" % (name, last["show.work_p50"] / 1000, last["show.work_p99"] / 1000, last["show.work_max"] / 1000, last["show.budget"] / 1000, late, skipped, big >> 20))
    return late, skipped, read_pictures(whole_film(d.record))


movie = WORK + "/movie.mp4"
p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "320x180", "-r", str(FPS), "-i", "-", "-f", "lavfi", "-i", "sine=440:r=48000", "-shortest",
                      "-vf", "scale=1920:1080:flags=neighbor", "-c:v", "libx264", "-preset", "veryfast", "-crf", "16", "-g", "30", "-pix_fmt", "yuv420p", "-c:a", "aac", movie], stdin=subprocess.PIPE)
for n in range(FRAMES):
    p.stdin.write(picture(9, n))
p.stdin.close()
p.wait()
try:
    plain = run("plain", movie)
    note("free memory: %s" % subprocess.run(["free", "-m"], capture_output=True, text=True).stdout.splitlines()[1])
    said = subprocess.run([BIN + "/freemix-cli", "live-delay-estimate", WORK + "/plain.freemix", str(WINDOW)], capture_output=True, text=True, check=True).stdout
    mib = re.search(r"^mib=(\d+)", said, re.M).group(1)
    note("estimate for 30 s: %s MiB" % mib)
    late, skipped, got = run("delayed", movie, "--live-delay", "%d=%d" % (MOVIE, WINDOW), "--live-delay-mib", mib)
    check("no late or skipped tick without a delay", plain[:2] == (0, 0), plain[:2])
    check("no late or skipped tick with one", (late, skipped) == (0, 0), (late, skipped))
    steps = [i - p[1] for i, p in enumerate(got) if p]
    check("the picture is exactly 900 frames late", steps[-1] - steps[0] == 900 and len(set(steps)) == 2, sorted(set(steps)))
    check("no broken picture", None not in got[next(i for i, p in enumerate(got) if p):])
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS delay_load")
sys.exit(bool(show.FAILED))
