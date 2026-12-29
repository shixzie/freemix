"""A show whose Program carries numbered pictures and a click each second, sent to any stream targets, and
the search for its secrets. For stream_receivers.py and stream_failover.py. Linux only."""
import json, os, secrets, signal, subprocess, threading, time, urllib.request
import stream_lab as lab
from program_film import whole_film

BIN = os.environ["FM_BIN"]


def target(n, protocol, endpoint, key, backup=None, passphrase=None, kbps=2500, attempts=200, delay=200):
    return {"id": n, "name": "T%d" % n, "protocol": protocol, "endpoint": endpoint, "backup_endpoint": backup, "key": key, "output": None,
            "startup": "Stopped", "running": False, "video_bitrate_kbps": kbps, "reconnect_delay_ms": delay, "reconnect_attempts": attempts,
            "srt_latency_ms": 200 if protocol == "Srt" else None, "srt_passphrase": passphrase}


class Watch(threading.Thread):
    """Looks for the secrets in the arguments and environment of the daemon's children, many times a second."""

    def __init__(self, pid, words):
        super().__init__(daemon=True)
        self.root, self.words, self.seen, self.leaks, self.on = pid, [w.encode() for w in words], set(), set(), True

    def run(self):
        while self.on:
            up = {}
            for name in filter(str.isdigit, os.listdir("/proc")):
                try:
                    with open("/proc/%s/stat" % name) as f:
                        up[int(name)] = int(f.read().rsplit(")", 1)[1].split()[1])
                except (OSError, IndexError):
                    pass
            for pid in up:
                at = pid
                while at in up and at != self.root:
                    at = up[at]
                if at != self.root:
                    continue
                for part in ("cmdline", "environ"):
                    try:
                        with open("/proc/%d/%s" % (pid, part), "rb") as f:
                            data = f.read()
                    except OSError:
                        continue
                    if part == "cmdline" and pid != self.root and b"ffmpeg" in data:
                        self.seen.add(pid)
                    if any(w in data for w in self.words):
                        self.leaks.add("%s of %d" % (part, pid))
            time.sleep(0.03)


class Show:
    def __init__(self, work, targets, clip, words, options=(), size=(1280, 720)):
        self.dir, self.words, self.answers = work, words, []
        os.makedirs(work + "/home", 0o700)
        self.http, self.control = lab.ports(2)
        self.token, self.admin = secrets.token_hex(24), secrets.token_hex(24)
        self.env = dict(os.environ, HOME=work + "/home", FREEMIX_OPERATOR_TOKEN=self.token, FREEMIX_ADMIN_TOKEN=self.admin)
        self.bundle = work + "/show.freemix"
        subprocess.run([BIN + "/freemix-cli", "new", self.bundle], check=True, stdout=subprocess.DEVNULL, env=self.env)
        os.makedirs(self.bundle + "/assets", exist_ok=True)
        os.link(clip, self.bundle + "/assets/program.mp4")
        with open(self.bundle + "/project.json") as f:
            whole = json.load(f)
        p, rate = whole["project"], {"num": 30, "den": 1}
        p["settings"]["frame_rate"] = rate
        p["settings"]["video"].update(dims={"width": size[0], "height": size[1]}, rate=rate)
        row = p["inputs"][0]
        row["kind"] = {"Media": {"asset_uri": "asset://program.mp4", "playback": {"end_action": "Loop"}}}
        p["main_mix"] = {"desired_program": row["id"], "desired_preview": p["inputs"][1]["id"]}
        p["automix"].update(enabled=False)
        for t in targets:
            t["output"] = p["outputs"][0]["id"]
        p["stream_targets"] = targets
        with open(self.bundle + "/project.json", "w") as f:
            json.dump(whole, f)
        self.log = work + "/daemon.log"
        args = [BIN + "/freemixd", "serve", self.bundle, "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                # What Program itself showed, to compare what the receivers got with.
                "--record-program", work + "/program.mp4", "--record-on-start"]
        for t in targets:
            args += ["--allow-stream", str(t["id"])]
        self.p = subprocess.Popen(args + list(options), env=self.env, stdin=subprocess.DEVNULL, stdout=open(self.log, "w"), stderr=subprocess.STDOUT)
        lab.RUNNING.append(self.p)
        self.watch = Watch(self.p.pid, words)
        self.watch.start()
        if not lab.wait(60, lambda: self.p.poll() is not None or self.media()) or self.p.poll() is not None:
            raise RuntimeError("the daemon did not start: " + lab.text(self.log)[-900:])
        time.sleep(1.5)

    def ask(self, path, body=None):
        q = urllib.request.Request("http://127.0.0.1:%d%s" % (self.http, path), data=None if body is None else json.dumps(body).encode(),
                                   headers={"Authorization": "Bearer " + self.token, "Content-Type": "application/json"})
        with urllib.request.urlopen(q, timeout=10) as r:
            said = r.read().decode()
        if any(w in said for w in self.words):
            self.answers.append(path)
        return json.loads(said) if said.strip() else None

    def media(self):
        try:
            return self.ask("/api/media/status")
        except OSError:
            return None

    def state(self, n):
        for _ in range(20):
            now = self.media()
            if now:
                return next(d for d in now["destinations"] if d["kind"] == "stream" and d["id"] == n)
            time.sleep(0.1)
        raise RuntimeError("no status: " + lab.text(self.log)[-600:])

    def start(self, *ids):
        for n in ids:
            self.ask("/api/stream/start", {"target": n})

    def stop(self, *ids):
        for n in ids:
            self.ask("/api/stream/stop", {"target": n})

    def live(self, n, seconds=20):
        return lab.wait(seconds, lambda: self.state(n)["state"] == "live")

    def off(self, *ids):
        return lab.wait(30, lambda: all(self.state(n)["state"] in ("off", "stopped") for n in ids))

    def program(self):
        """After end(): the daemon's own recording of Program."""
        out = lab.Take(whole_film(self.dir + "/program.mp4"))
        if out.repeated:
            print("       Program itself repeated %d pictures; the daemon skipped %s ticks" % (out.repeated, self.skipped))
        return out

    def end(self):
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, "stats", "--json"], capture_output=True, text=True, timeout=60,
                           env=dict(self.env, FREEMIX_CONTROL_TOKEN=self.token))
        try:
            self.skipped = next(row["value"] for row in json.loads(r.stdout)["rows"] if row["metric"] == "show.skipped")
        except (ValueError, KeyError, StopIteration):
            self.skipped = "an unknown number of"
        self.watch.on = False
        self.watch.join()
        self.p.send_signal(signal.SIGTERM)
        try:
            return self.p.wait(60)
        except subprocess.TimeoutExpired:
            self.p.kill()
            return "hung"

    def leaks(self):
        """Every place outside the project file where a secret was seen."""
        # The CLI's views for a person and for an agent, besides the answers of the HTTP interface.
        for words in (["status", self.bundle, "--json"], ["stream-services", self.bundle]):
            r = subprocess.run([BIN + "/freemix-cli", *words], capture_output=True, text=True, env=self.env, timeout=60)
            if any(w in r.stdout + r.stderr for w in self.words):
                self.answers.append("freemix-cli " + words[0])
        out = sorted(self.watch.leaks) + sorted(set(self.answers))
        said = lab.text(self.log)
        if any(w in said for w in self.words):
            out.append("the daemon's log")
        # What the daemon keeps: the journal and its receipts. The project itself has to hold the keys.
        for root, _, names in os.walk(self.dir):
            for name in names:
                path = os.path.join(root, name)
                if name == "project.json" or path == self.log or name.endswith(".mp4") or "autosave" in path:
                    continue
                with open(path, "rb") as f:
                    data = f.read()
                if any(w.encode() in data for w in self.words):
                    out.append(os.path.relpath(path, self.dir))
        return out
