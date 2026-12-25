"""See record_disk.sh. Linux only, as root: it mounts small disks."""
import json, mmap, os, re, secrets, signal, socket, struct, subprocess, sys, time, urllib.request, wave

WORK, BIN = os.environ["FM_WORK"], os.environ["FM_BIN"]
ADMIN, OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32), secrets.token_hex(32)
FAILED = []


def check(name, good, detail=""):
    print(("  ok   " if good else "  FAIL ") + name + (" | " + str(detail)[:700] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Show:
    def __init__(self, name, second=None):
        self.dir = d = "%s/%s" % (WORK, name)
        for x in ("/home", "/rec", "/other", "/web"):
            os.makedirs(d + x, 0o700)
        with open(d + "/gate", "wb") as f:
            f.write(bytes(16))
        self.held = open(d + "/gate", "r+b")
        self.gate = mmap.mmap(self.held.fileno(), 16)
        self.second = second or d + "/other"
        self.http, self.control = port(), port()
        env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN)
        subprocess.run([BIN + "/freemix-cli", "new", d + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
        whole = json.load(open(d + "/s.freemix/project.json"))
        p = whole["project"]
        for row in p["inputs"]:
            if "Simulated" in row["kind"]:
                row["kind"]["Simulated"]["audio"] = {"Sine": {"frequency_hz": 997}}
        p["stream_targets"] = [{"id": 6, "name": "plain", "protocol": "Hls", "endpoint": "hls://%s/web/plain" % d, "backup_endpoint": None, "key": None,
                                "output": p["outputs"][0]["id"], "startup": "ReconcileDesiredState", "running": True, "video_bitrate_kbps": 2500,
                                "reconnect_delay_ms": 200, "reconnect_attempts": 10, "srt_latency_ms": None, "srt_passphrase": None}]
        json.dump(whole, open(d + "/s.freemix/project.json", "w"))
        env.update(LD_PRELOAD=WORK + "/slow_disk.so", SLOW_ROOT=d + "/rec", SLOW_SEE=d + "/rec", SLOW_GATE=d + "/gate", SLOW_LOG=d + "/calls")
        self.p = subprocess.Popen([os.environ.get("DISK_BIN", BIN + "/freemixd"), "serve", d + "/s.freemix", "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                                   "--allow-stream", "6", "--record-program", d + "/rec/a.mp4", "--record-wav", "--record-program-2", self.second + "/b.mp4"],
                                  stdin=subprocess.DEVNULL, stdout=open(d + "/log", "w"), stderr=subprocess.STDOUT, env=env)
        self.until("stream on air", 40, lambda: self.row("stream", 6)["state"] == "live")

    def text(self):
        return open(self.dir + "/log").read()

    def media(self):
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + OPERATOR})
        with urllib.request.urlopen(q, timeout=5) as r:
            return json.load(r)

    def row(self, kind, n):
        return next(x for x in self.media()["destinations"] if x["kind"] == kind and x["id"] == n)

    def until(self, what, seconds, ready):
        end = time.time() + seconds
        while time.time() < end:
            try:
                got = ready()
                if got:
                    return got
            except (OSError, KeyError, StopIteration, ValueError):
                pass
            time.sleep(0.05)
        print(self.text()[-2500:])
        raise SystemExit("FAILED: no %s in %d s" % (what, seconds))

    def cli(self, *args):
        """(exit code, all it said, seconds)"""
        begun = time.monotonic()
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *args], capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=ADMIN))
        return r.returncode, (r.stdout + r.stderr).strip(), time.monotonic() - begun

    def firing(self):
        said = json.loads(self.cli("alerts", "--json")[1])
        return {a["rule"]: a.get("value_milli") for a in said["health"]["alerts"]}

    def stall(self, seconds, level=2):
        self.gate[8:16] = struct.pack("=Q", level)
        self.gate[0:8] = struct.pack("=Q", time.monotonic_ns() + int(seconds * 1e9))

    def ticking(self, seconds):
        """Program's frames while the caller waits, and the pictures that HLS had to repeat."""
        a, at = self.row("stream", 6), time.monotonic()
        time.sleep(seconds)
        b, took = self.row("stream", 6), time.monotonic() - at
        return (b["accepted"] - a["accepted"]) / took, b["repeated"] - a["repeated"] + b["dropped"] - a["dropped"]

    def end(self):
        begun = time.monotonic()
        self.p.send_signal(signal.SIGTERM)
        try:
            code = self.p.wait(60)
        except subprocess.TimeoutExpired:
            self.p.kill()
            code = "hung"
        return code, time.monotonic() - begun


def movie(path):
    """(frames, frames missing between them by their times, error text)"""
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0", path], capture_output=True, text=True)
    at = sorted(float(x.strip(",")) for x in r.stdout.split() if x.strip(","))
    gone = sum(round((b - a) * 30) - 1 for a, b in zip(at, at[1:]))
    seen = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-f", "null", "-"], capture_output=True, text=True)
    return len(at), gone, (r.stderr + seen.stderr).strip()


def case_start(s):
    code, said, took = s.cli("record", "start", "1")
    check("a start on a good disk answers with the open file", code == 0 and "recording take=1" in said, "%s (%.0f ms)" % (said, took * 1000))
    time.sleep(2)
    check("it stops", s.cli("record", "stop", "1", "--wait")[0] == 0)
    s.stall(5)
    code, said, took = s.cli("record", "start", "1")
    check("on a stalled disk it answers `starting` and does not wait", code == 0 and "starting take=2" in said and took < 1, "%s (%.0f ms)" % (said, took * 1000))
    rate, repeats = s.ticking(3)
    check("the show goes on meanwhile", rate > 29 and repeats == 0, "%.1f frames a second, %d repeated" % (rate, repeats))
    _, said, _ = s.cli("status")
    check("the status says that the files are being opened", "files=opening" in said, said)
    s.until("open files", 8, lambda: s.row("recorder", 1)["recording"]["opened"])
    time.sleep(2)
    check("it stops", s.cli("record", "stop", "1", "--wait")[0] == 0)
    n, gone, wrong = movie(s.dir + "/rec/a-002.mp4")
    check("that take has everything since its start", n > 180 and gone == 0 and not wrong, (n, gone, wrong))
    with open(s.dir + "/rec/a-003.mp4", "w") as f:
        f.write("mine")
    code, said, _ = s.cli("record", "start", "1")
    check("a file that is there is refused by name", code == 3 and "the file exists already" in said, said)
    check("and left alone", open(s.dir + "/rec/a-003.mp4").read() == "mine")
    row = s.row("recorder", 1)
    check("the status keeps the reason", row["fault"] == "destination already exists" and row["recording"]["refused"] == "file_exists", row)
    s.cli("record", "stop", "1")
    time.sleep(0.3)  # A stop and a start within one frame are no new start.
    os.chmod(s.dir + "/rec", 0o555)
    code, said, _ = s.cli("record", "start", "1")
    check("so is a folder without permission", code == 3 and "no permission" in said, said)
    os.chmod(s.dir + "/rec", 0o700)
    s.cli("record", "stop", "1")
    time.sleep(0.3)
    code, said, _ = s.cli("record", "start", "1")
    check("the next start works", code == 0 and "recording" in said, said)
    time.sleep(2)
    check("it stops", s.cli("record", "stop", "1", "--wait")[0] == 0)
    names = " ".join(x["file"] for m in os.listdir(s.dir + "/rec") if m.startswith("freemix-session") and m.endswith(".json") for x in json.load(open(s.dir + "/rec/" + m))["files"])
    check("the session lists what was recorded and nothing else", "a-003" not in names and "a.mp4" in names and "a-002.mp4" in names, names)
    s.end()


def case_gap(s):
    for n in "12":
        code, said, _ = s.cli("record", "start", n)
        check("recorder %s starts" % n, code == 0, said)
    time.sleep(4)
    s.stall(16)
    rate, repeats = s.ticking(5)
    now = s.firing()
    check("a stall of five seconds is a warning", "RecordingBehind" in now and "RecordingGap" not in now, now)
    more, again = s.ticking(9)
    now = s.firing()
    check("one of fourteen has cost frames", now.get("RecordingGap", 0) > 0, now)
    check("the show and HLS did not notice", min(rate, more) > 29 and repeats + again == 0, "%.1f and %.1f frames a second, %d repeated" % (rate, more, repeats + again))
    time.sleep(9)
    take = s.row("recorder", 1)["recording"]
    check("the warning is over and the loss is still told", "RecordingBehind" not in s.firing() and "RecordingGap" in s.firing(), s.firing())
    check("the disk has caught up", take["unsynced_ms"] < 2500 and take["lost_frames"] > 0, take)
    accepted = s.row("recorder", 1)["accepted"]
    check("the stop is not a failure", s.cli("record", "stop", "1", "--wait")[0] == 0 and s.cli("record", "stop", "2", "--wait")[0] == 0)
    row = s.row("recorder", 1)
    code, took = s.end()
    lost = row["recording"]["lost_frames"]
    n, gone, wrong = movie(s.dir + "/rec/a.mp4")
    check("the file lacks exactly the frames that were counted", gone == lost and n + gone == row["accepted"] and not wrong, "%d frames, %d missing, counted %d of %d %s" % (n, gone, lost, row["accepted"], wrong))
    with wave.open(s.dir + "/rec/a.wav") as w:
        check("the WAV is as long as the show", abs(w.getnframes() - row["accepted"] * 1600) <= 1, (w.getnframes(), row["accepted"] * 1600))
    n, gone, wrong = movie(s.second + "/b.mp4")
    check("the recorder on the other disk lost nothing", gone == 0 and n >= accepted and not wrong, (n, gone, wrong))
    book = json.loads(open(s.dir + "/rec/.freemix-record-a.mp4.fmr").read())["body"]
    check("the take's book has the gap", sum(g["frames"] for g in book["gaps"]) == lost, book["gaps"])
    sheet = [json.load(open(s.dir + "/rec/" + m)) for m in os.listdir(s.dir + "/rec") if m.startswith("freemix-session") and m.endswith(".json")]
    rows = [f for m in sheet for f in m["files"] if f["file"].endswith("a.mp4")]
    check("the session has it too", len(rows) == 1 and rows[0]["reason"] == "recording_gap" and rows[0]["state"] == "Incomplete" and
          sum(g["end"] - g["start"] for g in rows[0]["gaps"] if g["kind"] == "RecordingGap") == lost, rows)
    check("the daemon ends well and says it", code == 0 and "too slow for %d frames" % lost in s.text(), (code, took, s.text()[-600:]))


def case_rhythm(s):
    """A disk that holds everything for 2 s in every 5 s. With DISK_ONLY_COUNT an older daemon can be counted too."""
    s.cli("record", "start", "1")
    time.sleep(3)
    begun, a = time.monotonic(), s.media()["destinations"]
    for _ in range(6):
        s.stall(2)
        time.sleep(5)
    b, took = s.media()["destinations"], time.monotonic() - begun
    said = {}
    for x, y in zip(a, b):
        if y["accepted"] > x["accepted"]:
            said["%s %d" % (y["kind"], y["id"])] = ((y["accepted"] - y["silent"] - x["accepted"] + x["silent"]) / took, y["repeated"] - x["repeated"], y["dropped"] - x["dropped"])
    time.sleep(3)
    s.cli("record", "stop", "1", "--wait")
    row = s.row("recorder", 1)
    s.end()
    n, gone, wrong = movie(s.dir + "/rec/a.mp4")
    line = "; ".join("%s: %.1f real frames a second, %d repeated, %d dropped" % (k, *v) for k, v in said.items())
    print("  %s; file: %d of %d frames, %d missing" % (line, n, row["accepted"], gone))
    if not os.environ.get("DISK_ONLY_COUNT"):
        check("nobody notices", all(v[0] > 29.5 and v[1] == v[2] == 0 for v in said.values()), line)
        check("and nothing is lost", n == row["accepted"] and gone == 0 and not wrong, (n, gone, wrong))


def case_unfinished(s):
    s.cli("record", "start", "1")
    time.sleep(4)
    s.stall(600)
    time.sleep(3)
    begun = time.monotonic()
    s.cli("record", "stop", "1")
    row = s.until("answer to the stop", 25, lambda: (lambda r: r if r["state"] == "failed" else None)(s.row("recorder", 1)))
    took = time.monotonic() - begun
    take = row["recording"]
    check("the stop is answered within its deadline", took < 18.5 and row["fault"] == "disk_did_not_finish", "%.1f s, %s" % (took, row["fault"]))
    check("with the seconds on the disk and not", take["synced_ms"] > 1000 and take["unsynced_ms"] > 2000, take)
    line = s.until("log line", 3, lambda: re.search(r"FREEMIXD_RECORDER_UNFINISHED.*", s.text()))
    check("the log names the file", line.group(0).endswith("/rec/a.mp4"), line.group(0))
    s.until("alert", 4, lambda: "DiskWriteFailed" in s.firing())
    rate, repeats = s.ticking(2)
    check("the show goes on", rate > 29 and repeats == 0, "%.1f, %d" % (rate, repeats))
    s.stall(0)
    time.sleep(3)
    n, gone, wrong = movie(s.dir + "/rec/a.mp4")
    check("once the disk is back the writer finishes the file", n == row["accepted"] and gone == 0 and not wrong, (n, row["accepted"], gone, wrong))
    s.cli("record", "start", "1")
    time.sleep(3)
    s.stall(25)
    time.sleep(2)
    code, took = s.end()
    check("a shutdown on a hung disk ends", code != "hung" and took < 30, "exit %s after %.1f s" % (code, took))
    check("and names what is missing", "are not; the next launch mends" in s.text(), s.text()[-700:])


class Disk:
    """A small disk of its own. One writer serves each disk, so a second folder on the same one would not do."""

    def __init__(self, name, size):
        self.path = "%s/%s" % (WORK, name)
        os.makedirs(self.path)
        subprocess.run(["mount", "-t", "tmpfs", "-o", "size=" + size, "tmpfs", self.path], check=True)

    def __enter__(self):
        return self.path

    def __exit__(self, *_):
        subprocess.run(["umount", "-l", self.path])


def case_full(name):
    with Disk("small", "1100m") as small:
        s = Show(name, small)
        try:
            code, said, _ = s.cli("record", "start", "2")
            check("a recording starts on a disk that is almost full", code == 0 and "recording" in said, said)
            time.sleep(5)
            with open(small + "/other", "wb") as f:
                try:
                    while True:
                        f.write(bytes(1 << 20))
                        f.flush()
                except OSError:
                    pass
            row = s.until("end of the take", 20, lambda: (lambda r: r if r["state"] == "failed" and r["failure"] else None)(s.row("recorder", 2)))
            check("the take ends and the status names the cause", row["failure"]["code"] == "DiskFull", (row["fault"], row["failure"]))
            s.until("alert", 4, lambda: "DiskWriteFailed" in s.firing())
            rate, repeats = s.ticking(2)
            check("the show goes on", rate > 29 and repeats == 0, "%.1f, %d" % (rate, repeats))
            n, gone, wrong = movie(small + "/b.mp4")
            check("what fitted plays", n > 60 and gone == 0 and not wrong, (n, gone, wrong))
            code, said, _ = s.cli("record", "start", "1")
            check("a take on another disk starts", code == 0 and "recording" in said, said)
            s.cli("record", "stop", "2")
            time.sleep(0.3)
            code, said, _ = s.cli("record", "start", "2")
            check("one on the full disk is refused", code == 3 and "no space" in said, said)
            time.sleep(2)
            check("the other one stops well", s.cli("record", "stop", "1", "--wait")[0] == 0 and movie(s.dir + "/rec/a.mp4")[0] > 45)
        finally:
            s.end()


for name in sys.argv[1:]:
    print("== " + name, flush=True)
    if name == "full":
        case_full(name)
        continue
    with Disk("second-" + name, "3g") as second:
        show = Show(name, second)
        try:
            {"start": case_start, "gap": case_gap, "rhythm": case_rhythm, "unfinished": case_unfinished}[name](show)
        finally:
            if show.p.poll() is None:
                show.p.kill()
                show.p.wait()
print("FAIL %d: %s" % (len(FAILED), "; ".join(FAILED)) if FAILED else "all good")
sys.exit(1 if FAILED else 0)
