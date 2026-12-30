"""The scenarios of perf_show.sh. Everything stays in the directory given: media (kept), one directory for each
run, results.jsonl. A scenario changes a base show (two numbered files looping, recorder 1 and an HLS stream of
Program), may ask for more launch options, and may operate the show while it is measured."""
import collections, glob, json, os, re, secrets, shutil, signal, socket, subprocess, sys, threading, time, urllib.request
from program_film import film_fault

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import perf_media as media
import perf_names
from perf_scenes import SCENES
from soak_media import TABLE, checksum

ROOT = sys.argv[1]
BIN = ROOT + "/bin"
SECONDS = int(os.environ.get("PERF_SECONDS", "60"))
# The longest time between two ticks. The 0.2 % that may be late are meant for stray single frames, and would let one stall of four pictures pass at
# 30 a second. 100 ms is three pictures there and six at 60 a second, below the eight that the show makes up (from the ninth on it skips).
GAP_MS = 100
CPUS = int(os.environ.get("PERF_CPUS", "8"))
FORMATS = {"720p30": (1280, 720, 30), "720p60": (1280, 720, 60), "1080p30": (1920, 1080, 30), "1080p60": (1920, 1080, 60), "2160p30": (3840, 2160, 30),
           # Not a show size: what a frame costs where the full canvas is too much for the daemon to answer.
           "540p30": (960, 540, 30), "360p30": (640, 360, 30)}
FAILED = []


def ports(n):
    held = [socket.socket() for _ in range(n)]
    for s in held:
        s.bind(("127.0.0.1", 0))
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def numbers(text):
    """The kernel's lists: 0-2,8 is 0, 1, 2, 8."""
    out = set()
    for part in text.strip().split(","):
        a, _, b = part.partition("-")
        out.update(range(int(a), int(b or a) + 1))
    return out


class Places(threading.Thread):
    """Four times a second: the processor of the show thread, and whether a running thread of an encoder is on the same core."""

    def __init__(self, show):
        super().__init__(daemon=True)
        self.show, self.pid, self.over = show, show.child.pid, threading.Event()
        self.seen, self.moved, self.same, self.beside, self.last = collections.Counter(), 0, 0, 0, None
        self.near = {}
        self.began, self.waited = time.time(), self.waiting()

    def waiting(self):
        """Seconds that the show thread was ready to run and had no processor."""
        try:
            with open("/proc/%d/task/%d/schedstat" % (self.pid, self.pid)) as f:
                return int(f.read().split()[1]) / 1e9
        except (OSError, IndexError):
            return None

    @staticmethod
    def place(path):
        """(state, processor)"""
        with open(path) as f:
            rest = f.read().rsplit(") ", 1)[1].split()
        return rest[0], int(rest[36])

    def siblings(self, cpu):
        if cpu not in self.near:
            try:
                with open("/sys/devices/system/cpu/cpu%d/topology/thread_siblings_list" % cpu) as f:
                    self.near[cpu] = numbers(f.read()) - {cpu}
            except (OSError, ValueError):
                self.near[cpu] = set()
        return self.near[cpu]

    def run(self):
        below, looks = [], 0
        while not self.over.wait(0.25):
            if looks % 16 == 0:
                below = list(self.show.cpu()[1])
            looks += 1
            try:
                at = self.place("/proc/%d/task/%d/stat" % (self.pid, self.pid))[1]
            except (OSError, IndexError):
                return
            busy = set()
            for path in (p for pid in below for p in glob.glob("/proc/%d/task/*/stat" % pid)):
                try:
                    state, cpu = self.place(path)
                except (OSError, IndexError):
                    continue
                if state == "R":
                    busy.add(cpu)
            self.seen[at] += 1
            self.moved += self.last not in (None, at)
            self.last = at
            self.same += at in busy
            self.beside += bool(self.siblings(at) & busy)

    def told(self):
        now, took = self.waiting(), time.time() - self.began
        self.over.set()
        self.join(10)
        looks = max(1, sum(self.seen.values()))
        wait = None if None in (now, self.waited) else (now - self.waited) / took * 1000
        return {"show_cpus": dict(self.seen.most_common()), "show_moved": self.moved, "show_looks": looks, "encoder_same_cpu": self.same / looks,
                "encoder_same_core": self.beside / looks if any(self.near.values()) else None, "show_waited_ms_per_s": wait}


def places_line(r):
    beside, wait = r["encoder_same_core"], r["show_waited_ms_per_s"]
    return "the show thread ran on processors %s; elsewhere than before in %d of %d looks; a running encoder thread on its processor in %.0f %% of them, on the other half of its core in %s; it waited for a processor %s" % (
        ", ".join("%d (%.0f %%)" % (c, 100 * n / r["show_looks"]) for c, n in r["show_cpus"].items()), r["show_moved"], r["show_looks"], 100 * r["encoder_same_cpu"],
        "unknown (the machine names no halves)" if beside is None else "%.0f %%" % (100 * beside), "for an unknown time" if wait is None else "%.1f ms in each second" % wait)


class Show:
    """One daemon with one project, made by a scenario."""

    def __init__(self, scene, canvas):
        self.scene, self.canvas = scene, canvas
        self.w, self.h, self.fps = FORMATS[canvas]
        if scene.get("portrait"):
            self.w, self.h = self.h, self.w
        self.dir = "%s/run/%s-%s" % (ROOT, scene["name"], canvas)
        shutil.rmtree(self.dir, ignore_errors=True)
        os.makedirs(self.dir + "/home")
        self.bundle = self.dir + "/show.freemix"
        self.tokens = {k: secrets.token_hex(32) for k in ("OPERATOR", "VIEWER", "ADMIN")}
        self.hls = secrets.token_hex(32)
        self.http, self.control, self.hls_port, self.lan_port = ports(4)
        self.env = {"PATH": os.environ["PATH"], "HOME": self.dir + "/home"}
        self.recording = self.dir + "/program.mkv"
        self.options = ["--record-program", self.recording, "--record-bitrate-kbps", "8000", "--allow-stream", "2", "--hls-listen", "127.0.0.1:%d" % self.hls_port]
        self.notes, self.errors, self.serial, self.child, self.extra, self.helpers = [], [], 0, None, {}, []
        self.build()

    # ---------------------------------------------------------- the project

    def clip(self, name, make, *args):
        """A file of the shared store, linked into the project."""
        store = "%s/media/%s" % (ROOT, name)
        make(store, *args)
        link = self.bundle + "/assets/" + name
        os.makedirs(os.path.dirname(link), exist_ok=True)
        if os.path.isdir(store):
            shutil.copytree(store, link, copy_function=os.link)
            os.remove(link + "/done")
        else:
            os.link(store, link)
        return "asset://" + name

    def numbered(self, name, source, size=None, fps=None):
        w, h = size or (1920, 1080)
        if self.w == 3840 and not size:
            w, h = 3840, 2160
        fps = fps or self.fps
        return self.clip("%s-%d-%d.mp4" % (name, h, fps), media.numbered, source, (w, h), fps)

    def add(self, number, name, kind):
        self.p["inputs"].append(dict(json.loads(json.dumps(self.row)), id={"value": number}, name=name, kind=kind))
        self.p["input_audio_strips"].append(dict(json.loads(json.dumps(self.strip)), input={"value": number}))

    def movie(self, number, uri, end="Loop"):
        self.add(number, "Movie %d" % number, {"Media": {"asset_uri": uri, "playback": {"end_action": end}}})

    def add_scene(self, number, scene, layers, **more):
        """An input that shows a new scene of these layers."""
        rows = []
        for i, layer in enumerate(layers):
            at = layer.pop("at", (0, 0, self.w, self.h))
            turn = layer.pop("turn", {})
            source = layer.pop("input")
            rows.append(dict({"id": {"value": i + 1}, "name": "Layer %d" % (i + 1), "source": {"Input": {"id": {"value": source}}}, "enabled": True,
                              "geometry": dict({"translation_x": at[0], "translation_y": at[1], "width": at[2], "height": at[3]}, **turn), "z_order": i}, **layer))
        self.p["scenes"].append(dict({"id": {"value": scene}, "name": "Scene %d" % scene, "layers": rows}, **more))
        self.add(number, "Scene %d" % scene, {"Scene": {"scene_id": {"value": scene}, "audio_source": None}})

    def build(self):
        subprocess.run([BIN + "/freemix-cli", "new", self.bundle, "--name", "Perf"], check=True, stdout=subprocess.DEVNULL)
        with open(self.bundle + "/project.json") as f:
            whole = json.load(f)
        self.p = p = whole["project"]
        rate = {"num": self.fps, "den": 1}
        p["settings"]["frame_rate"] = rate
        p["settings"]["video"].update(dims={"width": self.w, "height": self.h}, rate=rate)
        self.row, self.strip = p["inputs"][0], p["input_audio_strips"][0]
        self.movie(10, self.numbered("a", 10))
        self.movie(11, self.numbered("b", 11))
        p["main_mix"] = {"desired_program": {"value": 10}, "desired_preview": {"value": 11}}
        p["automix"].update(enabled=False)
        p["stream_targets"] = [{"id": 2, "name": "HLS", "protocol": "Hls", "endpoint": "hls://%s/hls" % self.dir, "backup_endpoint": None, "key": None, "output": {"value": 1},
                                "startup": "ReconcileDesiredState", "running": True, "video_bitrate_kbps": 6000, "reconnect_delay_ms": 500, "reconnect_attempts": 1000,
                                "srt_latency_ms": None, "srt_passphrase": None}]
        self.scene["shape"](self)
        with open(self.bundle + "/project.json", "w") as f:
            json.dump(whole, f)

    # ---------------------------------------------------------- the daemon and its controls

    def start(self):
        env = dict(self.env, FREEMIXD_HLS_TOKEN=self.hls, **{"FREEMIX_%s_TOKEN" % k: v for k, v in self.tokens.items()})
        self.log = open(self.dir + "/daemon.log", "w")
        words = ["taskset", "-c", "0-%d" % (CPUS - 1), BIN + "/freemixd", "serve", self.bundle, "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control]
        self.child = subprocess.Popen(words + self.options, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=env, cwd=self.dir)
        end = time.time() + 90
        while time.time() < end:
            if self.child.poll() is not None:
                raise RuntimeError("the daemon ended with %d: %s" % (self.child.returncode, " / ".join(self.said().split("\n")) or "it wrote nothing"))
            if self.api("/api/status"):
                break
            time.sleep(0.1)
        else:
            raise RuntimeError("the daemon did not start: " + self.said())
        for _ in range(5):
            code, out, err = self.cli("agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % self.control)
            if code == 0:
                break
            time.sleep(1)
        else:
            raise RuntimeError("show.get: " + (err or out)[-400:] + " | " + self.said()[-400:])
        self.project = json.loads(out)["project"]

    def said(self):
        with open(self.dir + "/daemon.log", errors="replace") as f:
            return f.read()[-1500:].replace("usage", "")

    def api(self, path, token=None):
        ask = urllib.request.Request("http://127.0.0.1:%d%s" % (self.http, path), headers={"Authorization": "Bearer " + (token or self.tokens["OPERATOR"])})
        try:
            with urllib.request.urlopen(ask, timeout=10) as r:
                return json.load(r)
        except (OSError, ValueError):
            return None

    def cli(self, *words):
        try:
            r = subprocess.run([BIN + "/freemix-cli", *map(str, words)], stdin=subprocess.DEVNULL, capture_output=True, text=True, env=dict(self.env, FREEMIX_CONTROL_TOKEN=self.tokens["ADMIN"]), timeout=60)
            return r.returncode, r.stdout, r.stderr
        except subprocess.TimeoutExpired:
            return 124, "", "no answer in 60 s"

    def remote(self, *words, quiet=False):
        code, out, err = self.cli("remote", "127.0.0.1:%d" % self.control, *words)
        if code and not quiet:
            self.errors.append("%s: %s" % (" ".join(map(str, words)), (err or out).strip()[-200:]))
        return out if code == 0 else None

    def ask(self, method, **values):
        code, out, err = self.cli("agent", "call", method, json.dumps(values), "--control", "127.0.0.1:%d" % self.control, "--project", self.project)
        return json.loads(out) if code == 0 else None

    def act(self, grant, method, **values):
        error = ""
        for _ in range(4):
            now = self.ask("show.get")
            if now is None:
                continue
            self.serial += 1
            body = dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey="perf-%d" % self.serial)
            code, out, err = self.cli("agent", "call", method, json.dumps(body), "--control", "127.0.0.1:%d" % self.control, "--project", self.project, "--grant", grant)
            if code == 0:
                return json.loads(out)
            error = (err or out).strip()[-200:]
            if "revision_conflict" not in error:
                break
        self.errors.append("%s %s: %s" % (method, values, error))
        return None

    def arm(self, to):
        now = self.ask("show.get")
        return now is not None and str(now.get("desiredPreview")) == str(to) or self.act("switch", "switcher.preview", input=str(to)) is not None

    def take(self, to):
        now = self.ask("show.get")
        if now and str(now.get("desiredProgram")) == str(to):
            return True
        return self.arm(to) and self.act("switch", "switcher.cut") is not None

    # ---------------------------------------------------------- measuring

    def stats(self):
        page = self.ask("stats.get")
        if not page:
            return None
        out = {}
        for r in page["rows"]:
            name = r["metric"]
            if name == "cpu.thread":
                out.setdefault("threads", {})[r.get("subject", "")] = r.get("value") or 0
            elif name not in out:
                out[name] = r.get("value")
        out["encoders"], out["picture"] = page.get("encoders", []), page.get("picture")
        return out

    def cpu(self):
        """CPU seconds of the daemon, and of each process below it."""
        tick, up, spent = os.sysconf("SC_CLK_TCK"), {}, {}
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                with open("/proc/%s/stat" % pid) as f:
                    rest = f.read().rsplit(") ", 1)[1].split()
            except (OSError, IndexError):
                continue
            up[int(pid)], spent[int(pid)] = int(rest[1]), (int(rest[11]) + int(rest[12])) / tick
        below = {}
        for pid in up:
            at = pid
            while at in up and at != self.child.pid:
                at = up[at]
            if at == self.child.pid and pid != self.child.pid:
                below[pid] = spent[pid]
        return spent.get(self.child.pid, 0), below

    def watch(self, seconds):
        """Samples until the time is over. The daemon keeps its last 256 frames, so a sample comes more often than that."""
        rows, every = [], 256 / self.fps * 0.9
        first, began, (own, held) = self.stats(), time.time(), self.cpu()
        places = Places(self)
        places.start()
        used = 0
        while time.time() < began + seconds:
            time.sleep(min(every, max(0.2, began + seconds - time.time())))
            got = self.stats()
            if got:
                rows.append(got)
            # A process that ends takes its count along, so what was added is summed up as it goes.
            now, below = self.cpu()
            used += sum(max(0, v - held.get(pid, 0)) for pid, v in below.items())
            held.update(below)
        took = time.time() - began
        where = places.told()
        self.extra.update(where)
        self.notes.append(places_line(where))
        return first, rows, took, [(now - own) / took, used / took]

    def profile(self):
        """Where the show thread spends its time, by function; PERF_PROFILE=picture: the busiest threads."""
        if not os.environ.get("PERF_PROFILE") or not shutil.which("perf"):
            return
        # The process itself is the show thread.
        every = os.environ["PERF_PROFILE"] == "picture"
        data = self.dir + "/perf.data"
        subprocess.run(["perf", "record", "-q", "-F", "499", "-p" if every else "-t", str(self.child.pid), "-o", data, "sleep", "8"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        got = subprocess.run(["perf", "script", "-i", data, "-F", "tid,ip,sym,dso"], capture_output=True, text=True).stdout
        threads = collections.defaultdict(collections.Counter)
        with open("/proc/%d/maps" % self.child.pid) as f:
            base = min(int(l.split("-")[0], 16) for l in f if l.rstrip().endswith("/freemixd"))
        names = perf_names.Names(BIN + "/freemixd")
        for l in got.splitlines():
            m = re.match(r"\s*(\d+)\s+([0-9a-f]+)\s+(.*?)\s*\((.*)\)", l)
            if m:
                threads[int(m[1])][names.name(int(m[2], 16) - base) if m[4].endswith("/freemixd") else os.path.basename(m[4]) + " " + m[3]] += 1
        busiest = sorted(threads, key=lambda t: -sum(threads[t].values()))
        if every:
            print("  busy for, %% of 8 s: %s" % ", ".join("%s %.0f" % ("show" if t == self.child.pid else t, sum(threads[t].values()) / 39.92) for t in busiest[:14]))
        for t in busiest[:3] if every else [self.child.pid]:
            total = sum(threads[t].values())
            print("  profile of %s, %d samples:" % ("the show thread" if t == self.child.pid else "thread %d" % t, total))
            for name, n in threads[t].most_common(int(os.environ.get("PERF_PROFILE_LINES", "14"))):
                print("    %5.1f%% %s" % (100 * n / max(1, total), name[:260]))

    def stop(self):
        for h in self.helpers:
            h()
        self.helpers = []
        if self.child is None:
            return None
        if self.child.poll() is None:
            self.child.send_signal(signal.SIGTERM)
        try:
            code = self.child.wait(90)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait()
            code = "hung"
        self.child = None
        return code


def judge(path, fps, begin, end):
    """Of the seconds from begin to end: (pictures, repeats of the picture before, longest run of repeats, numbers left out within a clip, pictures that carry a number, seconds with the most repeats)"""
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "crop=iw:floor(ih/60):0:floor(ih/36),scale=40:1:flags=area,format=gray",
                          "-fps_mode", "passthrough", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    count = repeats = run = longest = missing = read = 0
    last, where = None, {}
    while True:
        row = p.stdout.read(40)
        if len(row) < 40:
            break
        count += 1
        if not begin * fps <= count < end * fps:
            continue
        got = None
        try:
            value = int(row.translate(TABLE), 2)
            source, frame = value >> 32, value >> 16 & 0xffff
            if source and value & 0xffff == checksum(source, frame):
                got = source, frame
        except ValueError:
            pass
        read += got is not None
        if got and last and got[0] == last[0]:
            step = got[1] - last[1]
            run = run + 1 if step == 0 else 0
            repeats += step == 0
            if step == 0:
                where[count // fps] = where.get(count // fps, 0) + 1
            longest = max(longest, run)
            if 1 < step < fps:
                missing += step - 1
        else:
            run = 0
        last = got
    p.wait()
    return count, repeats, longest, missing, read, sorted(sorted(where.items(), key=lambda t: -t[1])[:8])


def middle(values):
    values = sorted(v for v in values if v is not None)
    return values[len(values) // 2] if values else 0


def measure(scene, canvas):
    show = Show(scene, canvas)
    out = {"scene": scene["name"], "row": scene["row"], "canvas": "%dx%d" % (show.w, show.h), "rate": show.fps, "at": time.time()}
    try:
        show.start()
        if show.remote("record", "start", 1, "--wait", "--timeout-ms", "30000") is None:
            raise RuntimeError("the recorder did not start: " + show.errors[-1])
        recording = time.time()
        ready = scene.get("ready")
        if ready:
            ready(show)
        time.sleep(4)
        stop, worker = threading.Event(), None
        if scene.get("during"):
            worker = threading.Thread(target=scene["during"], args=(show, stop), daemon=True)
            worker.start()
        begin = time.time() - recording
        first, rows, took, cores = show.watch(SECONDS)
        show.profile()
        stop.set()
        if worker:
            worker.join(60)
        if not rows or not first:
            raise RuntimeError("no statistics")
        out.update(budget=rows[-1]["show.budget"] / 1000, p50=middle(r["show.work_p50"] for r in rows) / 1000, p99=max(r["show.work_p99"] or 0 for r in rows) / 1000,
                   max=max(r["show.work_max"] or 0 for r in rows) / 1000, late=rows[-1]["show.late"] - first["show.late"], skipped=rows[-1]["show.skipped"] - first["show.skipped"],
                   gap=max(r["show.gap_max"] for r in rows) / 1000, media_p99=max(r["show.media_p99"] or 0 for r in rows) / 1000, rss=max(r["memory.resident"] or 0 for r in rows) / 2**20, rss_first=(first["memory.resident"] or 0) / 2**20,
                   daemon_cores=cores[0], ffmpeg_cores=cores[1], queued=max([e["queued"] for r in rows for e in r["encoders"]] or [0]),
                   dropped=max([e["dropped"] for e in rows[-1]["encoders"]] or [0]), show_thread=middle(r["cpu.show_thread"] for r in rows) / 1000, frames=round(took * show.fps),
                   threads=dict(sorted(((k, middle(r.get("threads", {}).get(k) for r in rows)) for k in rows[-1].get("threads", {})), key=lambda t: -t[1])[:4]))
        if scene.get("after"):
            scene["after"](show)
        show.remote("record", "stop", 1, "--wait", "--timeout-ms", "60000")
        code = show.stop()
        if code != 0:
            show.errors.append("SIGTERM: exit %s" % code)
        show.errors += [fault for fault in [film_fault(show.recording)] if fault]
        count, repeats, longest, missing, read, where = judge(show.recording, show.fps, begin, begin + took)
        out.update(recorded=count, repeats=repeats, longest=longest, missing=missing, numbered=read, repeats_at=where)
        out.update(show.extra)
        told = [r["picture"] for r in rows if r.get("picture") and not r["picture"]["fits"]]
        if told:
            show.notes.append("the daemon said in %d of %d readings that its pictures are late; the last: %s" % (len(told), len(rows), json.dumps(told[-1])))
        why = []
        if out["p99"] > out["budget"]:
            why.append("p99 %.1f ms is over the %.1f ms of a frame" % (out["p99"], out["budget"]))
        # A stray catch-up on a shared machine is no failure of the show; a steady one is.
        if out["late"] + out["skipped"] > out["frames"] * 0.002:
            why.append("%d frames late and %d skipped of %d" % (out["late"], out["skipped"], out["frames"]))
        # Include start-up: a stall there must not disappear in a longer measurement.
        if out["gap"] > GAP_MS:
            why.append("%.3f ms between two ticks, %d are allowed" % (out["gap"], GAP_MS))
        if read > out["frames"] // 2 and repeats > max(2, out["frames"] * 0.005):
            why.append("%d repeated pictures" % repeats)
        if out["dropped"]:
            why.append("an encoder dropped %d" % out["dropped"])
        out["why"] = why + show.extra.get("why", [])
    except Exception as e:
        out["why"] = ["did not run: %s" % (str(e).strip() or repr(e))[-900:]]
        if show.child and show.child.poll() is None:
            before = show.cpu()[0]
            time.sleep(5)
            show.notes.append("the daemon used %.2f cores and did not keep up with its controls" % ((show.cpu()[0] - before) / 5))
            show.profile()
    finally:
        show.stop()
    out["errors"], out["notes"] = show.errors[:4], show.notes
    with open(ROOT + "/results.jsonl", "a") as f:
        f.write(json.dumps(out) + "\n")
    if not os.environ.get("PERF_KEEP"):
        shutil.rmtree(show.dir, ignore_errors=True)
    return out


HEAD = "%-12s %-8s %-9s %4s | %6s %6s | %6s %6s %6s %6s | %5s %6s | %6s | %s" % ("scenario", "row", "canvas", "fps", "daemon", "ffmpeg", "budget", "p50", "p99", "max", "late", "skip", "MiB", "verdict")


def line(r):
    if "p99" not in r:
        return "%-12s %-8s %-9s %4d | %s" % (r["scene"], r["row"], r["canvas"], r["rate"], "; ".join(r["why"])[:160].replace("\n", " "))
    return "%-12s %-8s %-9s %4d | %6.2f %6.2f | %6.1f %6.1f %6.1f %6.1f | %5d %6d | %6.0f | %s" % (
        r["scene"], r["row"], r["canvas"], r["rate"], r["daemon_cores"], r["ffmpeg_cores"], r["budget"], r["p50"], r["p99"], r["max"], r["late"], r["skipped"], r["rss"], "FAIL" if r["why"] else "PASS")


def main():
    wanted = (os.environ.get("PERF_SCENES") or " ".join(s["name"] for s in SCENES)).split()
    canvases = (os.environ.get("PERF_RATES") or "1080p30 1080p60").split()
    unknown = [n for n in wanted if n not in [s["name"] for s in SCENES]]
    if unknown:
        raise SystemExit("no such scenario: " + " ".join(unknown))
    with open("/proc/cpuinfo") as f:
        model = (re.search(r"model name\s*:\s*(.*)", f.read()) or [0, os.uname().machine])[1]
    where = "%s; %d of its %d virtual cores for the daemon and FFmpeg; no GPU" % (model, CPUS, os.cpu_count())
    print("machine: " + where, flush=True)
    done = []
    for turn in range(int(os.environ.get("PERF_ROUNDS", "1"))):
        for name in wanted:
            scene = next(s for s in SCENES if s["name"] == name)
            for canvas in canvases:
                r = measure(scene, canvas)
                done.append(r)
                if "p99" in r:
                    print("%s | load %.1f | longest gap %.1f ms | show thread %.2f cores, media p99 %.1f ms, queued %d, threads %s | recording %d pictures, %d repeats (longest %d), %d left out, %d numbered, repeats by second %s | memory %.0f to %.0f MiB" % (
                        line(r), os.getloadavg()[0], r["gap"], r["show_thread"], r["media_p99"], r["queued"], r["threads"], r["recorded"], r["repeats"], r["longest"], r["missing"], r["numbered"], r["repeats_at"], r["rss_first"], r["rss"]), flush=True)
                for n in r["notes"]:
                    print("  " + n)
                for e in r["errors"]:
                    print("  command refused: " + e.replace("\n", " "))
                said = "%s %s (%s): p99 frame work within the frame, at most 0.2 %% late or skipped, no gap over %d ms, 0.5 %% repeats" % (r["scene"], canvas, r["row"], GAP_MS)
                print(("FAIL %s | %s" % (said, "; ".join(r["why"]))) if r["why"] else "PASS " + said, flush=True)
                FAILED.extend([said] if r["why"] else [])
    print("\nms of work for each frame; cores used by the daemon and by its FFmpeg processes\n%s\n%s" % (where, HEAD))
    for r in done:
        print(line(r))
    sys.exit(1 if FAILED else 0)


if __name__ == "__main__":
    main()
