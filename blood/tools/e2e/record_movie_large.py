"""record_movie.sh 1080|720 [CODEC FPS [SECONDS]]: one recording for editing in that height, beside the same show without a recorder.

What it proves: the way from the encoder to the disk is wide enough. Without an argument the codec is dnxhr-hqx at 60 pictures a
second: 55 MB/s, as much as ProRes HQ, for a quarter of its processor time. So a file with a repeated picture or a cut points at the
pipe and not at the encoder. ProRes HQ can be asked for by name. prores_ks needs about 0.18 s of processor time for a picture of
1080 lines and 0.08 s for one of 720, so choose a rate that the machine can carry beside the show: with 1080 lines at 30 a second it
needs six processors for itself. The script says how much it had.
It also prints what the recorder costs the show: the daemon's own count of late and skipped frames, with and without it.
Its verdict needs a quiet machine."""
import glob, json, os, re, signal, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from delay_kit import coded, movie_bundle
from schedule_media import read_pictures
from schedule_restart import ADMIN, BIN, OPERATOR, VIEWER, WORK, check, note, ports

MOVIE, FRAMES = 50, 2700
SIZES = {"1080": (1920, 1080), "720": (1280, 720)}
CODECS = {"prores-lt": "prores_ks", "prores": "prores_ks", "prores-hq": "prores_ks", "dnxhr-hqx": "dnxhd", "dnxhr-hq": "dnxhd"}


class Show:
    """The daemon with this codec in slot 1, or without any recorder."""
    def __init__(self, bundle, codec):
        self.name = codec or "alone"
        self.http, control = ports(2)
        self.control = "127.0.0.1:%d" % control
        self.log = "%s/%s.log" % (WORK, self.name)
        self.stem = "%s/%s" % (WORK, self.name)
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN)
        os.makedirs(env["HOME"], exist_ok=True)
        asked = ["--record-program", self.stem + ".mov", "--record-codec", codec] if codec else []
        with open(self.log, "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(self.http), "--control-listen", self.control, *asked],
                                      stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        show.DAEMONS.append(self)

    def cli(self, *words):
        return subprocess.run([BIN + "/freemix-cli", "remote", self.control, *words], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=ADMIN), timeout=40)

    def answers(self):
        end = time.time() + 60
        while time.time() < end and self.p.poll() is None:
            if self.cli("stats", "--json").returncode == 0:
                return True
            time.sleep(0.2)
        return False

    def stats(self):
        return {r["metric"]: r.get("value") for r in json.loads(self.cli("stats", "--json").stdout)["rows"]}

    def slot(self):
        return next(r for r in json.loads(self.cli("record", "status", "--json").stdout)["recorders"] if r["recorder"] == 1).get("runtime") or {}

    def said(self):
        with open(self.log) as f:
            return f.read()

    def encoder(self):
        """(process, seconds of processor time) of the recorder's FFmpeg."""
        for pid in subprocess.run(["pgrep", "-P", str(self.p.pid)], capture_output=True, text=True).stdout.split():
            try:
                with open("/proc/%s/cmdline" % pid, "rb") as f:
                    if CODECS.get(self.name, "-").encode() not in f.read().split(b"\0"):
                        continue
                with open("/proc/%s/stat" % pid) as f:
                    return int(pid), sum(int(x) for x in f.read().rsplit(")", 1)[1].split()[11:13]) / os.sysconf("SC_CLK_TCK")
            except OSError:
                pass
        return None

    def end(self):
        """Its encoder does not outlive it, whichever way the script goes."""
        if self.p.poll() is None:
            left = self.encoder()
            self.p.kill()
            self.p.wait()
            if left:
                try:
                    os.kill(left[0], signal.SIGKILL)
                except OSError:
                    pass


def run(bundle, codec, fps, seconds):
    """-> the show's timing over `seconds`, and what the recorder says. None if it did not get that far."""
    d = Show(bundle, codec)
    try:
        if not check("%s: the daemon answers" % d.name, d.answers(), d.said()[-1500:]):
            return None
        for words in (["playlist", "set", "off", "1:%d:9000:cut" % MOVIE], ["playlist", "start"]):
            r = d.cli(*words)
            if not check("%s: %s" % (d.name, " ".join(words)), r.returncode == 0, r.stderr.strip()[:200]):
                return None
        time.sleep(3)
        if codec:
            r = d.cli("record", "start", "1", "--wait", "--timeout-ms", "20000")
            if not check("%s: the recording starts" % codec, r.returncode == 0, (r.stdout + r.stderr).strip()[:300]):
                return None
        time.sleep(2)
        a, busy, begun = d.stats(), d.encoder(), time.time()
        time.sleep(seconds)
        b, after, took = d.stats(), d.encoder(), time.time() - begun
        out = {"late": b["show.late"] - a["show.late"], "skipped": b["show.skipped"] - a["show.skipped"], "ticks": round(took * fps)}
        out.update({k: b["show.work_" + k] / 1000 for k in ("p50", "p99", "max")})
        if codec:
            out["row"] = d.slot()
            out["cores"] = (after[1] - busy[1]) / took if busy and after and busy[0] == after[0] else None
            r = d.cli("record", "stop", "1", "--wait", "--timeout-ms", "30000")
            check("%s: the recording stops" % codec, r.returncode == 0, (r.stdout + r.stderr).strip()[:300])
            end = time.time() + 30
            while time.time() < end and d.encoder():
                time.sleep(0.1)
            # Its counts are those of the take. What came after the first look, up to the stop, is only in the second.
            out["rows"] = [out["row"], d.slot()]
        d.p.terminate()
        check("%s: the daemon ends in order" % d.name, d.p.wait(60) == 0)
        out["log"] = d.said()
        out["files"] = sorted(glob.glob(d.stem + "*.mov"))
        return out
    finally:
        d.end()


def steady(pictures, holds, step=1):
    """What is wrong with a file in which each `step`th picture of the movie should come `holds` times: pictures that come more or less
    often, without the first and the last, and jumps from one to another."""
    runs = []
    for p in pictures:
        if runs and runs[-1][0] == p:
            runs[-1][1] += 1
        else:
            runs.append([p, 1])
    return [r for r in runs[1:-1] if r[0] is None or r[1] != holds] + [(a[0], b[0]) for a, b in zip(runs, runs[1:]) if a[0] and b[0] and b[0][1] != a[0][1] + step]


def drift(pictures, fps, holds, step):
    """By how many frames of the show the end of the file is later than its beginning, by the numbers in its pictures. A tick that is in
    no file makes this less than 0 and stays; a repeat for a tick that the show skipped is made good by the next picture."""
    late = [i - p[1] * holds / step for i, p in enumerate(pictures) if p]
    # Only the first two pictures of the movie: over a longer stretch a tick that is lost early would count as the beginning.
    return min(late[-fps:]) - min(late[:2 * holds]) if late else None


def kept(folder, name):
    """How many pictures the session of the daemon says this file has."""
    for path in glob.glob(folder + "/freemix-session*.json"):
        with open(path) as f:
            for row in json.load(f)["files"]:
                if os.path.basename(row["file"]) == name:
                    return row.get("frames")
    return None


def case(size, codec, fps, seconds):
    movie = WORK + "/movie.mp4"
    coded(MOVIE, FRAMES, movie)
    bundle = movie_bundle("wide", {"Media": {"asset_uri": "asset://movie.mp4"}}, movie, MOVIE, SIZES[size])
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    rate = {"num": fps, "den": 1}
    whole["project"]["settings"]["frame_rate"] = rate
    whole["project"]["settings"]["video"]["rate"] = rate
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    timing = "%-9s show work p50 %.2f p99 %.2f max %.2f ms of %.2f; the daemon counts %d late and %d skipped of about %d frames"
    alone = run(bundle, None, fps, seconds)
    if alone:
        note(timing % ("alone", alone["p50"], alone["p99"], alone["max"], 1000 / fps, alone["late"], alone["skipped"], alone["ticks"]))
    got = run(bundle, codec, fps, seconds)
    if not alone or not got:
        return
    note(timing % (codec, got["p50"], got["p99"], got["max"], 1000 / fps, got["late"], got["skipped"], got["ticks"]))
    gaps = [r.get("gaps") or {} for r in got["rows"]]
    repeated, silent, missing = (max(g.get(k, 0) for g in gaps) for k in ("repeated", "silent", "missing"))
    dropped = max(r.get("dropped_frames", 0) for r in got["rows"])
    note("the encoder had %s of %d processors; the recorder: %s" % ("%.2f" % got["cores"] if got["cores"] else "an unknown share", os.cpu_count(), got["rows"][1]))
    small = re.findall(r"FREEMIXD_RECORDER_PIPE\t.*", got["log"])
    check("the system gave the encoder a wide pipe", not small, small)
    cuts = re.findall(r"FREEMIXD_RECORDER_CUT\t.*", got["log"])
    check("no cut", not cuts, cuts)
    # `silent` are the repeats for ticks that the show itself skipped, for which there never was a picture. Nothing else is excused.
    check("the recorder repeated nothing but what the show skipped, and misses nothing", repeated == silent and dropped == repeated and missing == 0,
          {"repeated": repeated, "skipped by the show": silent, "missing": missing, "dropped": dropped})
    if not check("one file", len(got["files"]) == 1, got["files"]):
        return
    path = got["files"][0]
    pictures, big = read_pictures(path), os.path.getsize(path)
    note("%d pictures, %.0f MB, %.1f MB for each second of the show" % (len(pictures), big / 1e6, big / 1e6 / max(1, len(pictures)) * fps))
    told = kept(WORK, os.path.basename(path))
    check("the daemon counts as many pictures as the file has", told == len(pictures), (told, len(pictures)))
    if not check("it has the pictures of the whole time", len(pictures) >= seconds * fps, (len(pictures), seconds * fps)):
        return
    # The movie has 30 pictures a second: at 60 each is shown twice, at 15 every second one once.
    holds, step = max(1, fps // 30), max(1, 30 // fps)
    odd = steady(pictures, holds, step)
    # Each skipped tick is a repeat of the picture before it, and its own picture is one less: two marks.
    check("no picture is repeated or left out but for what the show skipped", len(odd) <= 2 * silent, (len(odd), silent, odd[:6]))
    check("no tick is missing from the file, whatever the show skipped", all(pictures) and drift(pictures, fps, holds, step) == 0, (pictures.count(None), drift(pictures, fps, holds, step)))


size, codec, fps, seconds = (sys.argv[1:] + ["1080", "dnxhr-hqx", "60", "10"][len(sys.argv) - 1:])[:4]
# The movie is 90 s long and starts 5 s before the measurement.
if size not in SIZES or codec not in CODECS or fps not in ("15", "30", "60") or not 1 <= int(seconds) <= 70:
    sys.exit("usage: record_movie.sh 1080|720 [%s 15|30|60 [SECONDS]], at most 70 s" % "|".join(CODECS))
try:
    case(size, codec, int(fps), int(seconds))
finally:
    for d in show.DAEMONS:
        d.end()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS record_movie %s %s %s" % (size, codec, fps))
sys.exit(1 if show.FAILED else 0)
