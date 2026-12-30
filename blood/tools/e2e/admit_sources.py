"""The runs behind admit_sources.sh. Linux only."""
import json, os, random, re, secrets, shutil, signal, socket, subprocess, sys, time, urllib.error, urllib.request
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import film_parts

BIN, WORK, MODE = sys.argv[1:4]
FPS, W, H, BITS = 30, 320, 180, 20
TOKENS = {r: secrets.token_hex(24) for r in ("OPERATOR", "VIEWER", "ADMIN", "GRAPHICS")}
CHILDREN = []
PLANTED = "planted-" + secrets.token_hex(12)


def say(text):
    print(text, flush=True)


def need(ok, what, seen=""):
    if not ok:
        raise SystemExit("  not so: %s %s" % (what, str(seen)[:2400]))
    say("  ok: " + what)


def port(kind=socket.SOCK_STREAM):
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def picture(source, count):
    """20 blocks across: 4 bits of the source, 16 of the frame."""
    word = source << 16 | (count & 0xFFFF)
    row = b"".join((b"\xeb" if word >> (BITS - 1 - i) & 1 else b"\x10") * (W // BITS) for i in range(BITS))
    return row * H


def movie(path, source, seconds):
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-",
                          "-f", "lavfi", "-i", "sine=440:sample_rate=48000", "-shortest", "-c:v", "libx264", "-preset", "ultrafast", "-g", "30", "-pix_fmt", "yuv420p",
                          "-c:a", "aac", path], stdin=subprocess.PIPE)
    for n in range(seconds * FPS):
        p.stdin.write(picture(source, n))
    p.stdin.close()
    if p.wait():
        raise SystemExit("ffmpeg could not make " + path)


def read_counts(path):
    """(source, count) of every recorded frame; None when it is not one of ours."""
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "scale=%d:%d:flags=area,format=gray" % (W, H),
                          "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    out, size, step = [], W * H, W // BITS
    while True:
        f = p.stdout.read(size)
        if len(f) < size:
            break
        line = f[W * (H // 2):W * (H // 2) + W]
        cells = [line[i * step + step // 2] for i in range(BITS)]
        if any(60 < c < 190 for c in cells):
            out.append(None)
            continue
        word = sum((c > 125) << (BITS - 1 - i) for i, c in enumerate(cells))
        out.append((word >> 16, word & 0xFFFF))
    p.wait()
    return out


class Station:
    def __init__(self):
        self.show, self.log = WORK + "/show.freemix", open(WORK + "/daemon.log", "a")
        self.http, self.control, self.proc = port(), port(), None
        os.makedirs(WORK + "/home", 0o700, exist_ok=True)
        os.makedirs(WORK + "/rec", exist_ok=True)
        self.starts = 0

    def start(self):
        self.starts += 1
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=TOKENS["OPERATOR"], FREEMIX_VIEWER_TOKEN=TOKENS["VIEWER"], FREEMIX_ADMIN_TOKEN=TOKENS["ADMIN"])
        self.proc = subprocess.Popen([BIN + "/freemixd", "serve", self.show, "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                                      "--native-media", "--record-program", WORK + "/rec/take%d.mp4" % self.starts, "--admissions", WORK + "/station/admissions.json",
                                      "--admission-folder", WORK + "/media"], env=env, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        for _ in range(300):
            if self.proc.poll() is not None:
                break
            try:
                return self.media()
            except OSError:
                time.sleep(0.2)
        raise SystemExit("the daemon is not ready: " + self.tail())

    def stop(self):
        self.proc.send_signal(signal.SIGTERM)
        code = self.proc.wait(60)
        need(code == 0, "the daemon stops by itself", "exit %s %s" % (code, self.tail()))

    def tail(self):
        return open(WORK + "/daemon.log").read()[-1500:]

    def media(self):
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + TOKENS["VIEWER"]})
        with urllib.request.urlopen(q, timeout=5) as r:
            return json.load(r)

    def status(self):
        q = urllib.request.Request("http://127.0.0.1:%d/api/status" % self.http, headers={"Authorization": "Bearer " + TOKENS["VIEWER"]})
        with urllib.request.urlopen(q, timeout=5) as r:
            return json.load(r)

    def preview(self, number):
        body = json.dumps({"input": number, "idempotency_key": "admit-" + secrets.token_hex(8)}).encode()
        q = urllib.request.Request("http://127.0.0.1:%d/api/switch/preview" % self.http, data=body, method="POST",
                                   headers={"Authorization": "Bearer " + TOKENS["OPERATOR"], "Content-Type": "application/json"})
        with urllib.request.urlopen(q, timeout=5) as r:
            r.read()

    def input(self, number):
        seen = self.media()
        for row in (seen.get("omt") or {}).get("inputs", []) + seen["inputs"]:
            if row["input"] == number:
                return row
        return None

    def cli(self, *words, role="ADMIN", ok=True):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKENS[role])
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *map(str, words)], env=env, capture_output=True, text=True, timeout=60)
        if ok and r.returncode:
            raise SystemExit("  %s: exit %d %s" % (" ".join(map(str, words))[:120], r.returncode, r.stderr[-400:]))
        return r

    def until(self, what, test, seconds=20):
        end = time.time() + seconds
        while time.time() < end:
            if self.proc.poll() is not None:
                raise SystemExit("the daemon ended: " + self.tail())
            seen = test()
            if seen:
                return say("  ok: " + what)
            time.sleep(0.1)
        raise SystemExit("  not in time: %s; %s; %s" % (what, json.dumps([self.media().get("omt"), self.media().get("inactive_inputs"), [(r["input"], r["state"], r["fault"]) for r in self.media()["inputs"]]])[:1200], open(WORK + "/children.log").read()[-400:]))

    def sources(self):
        rows = {}
        for line in self.cli("source").stdout.splitlines():
            m = re.match(r'source id=(\d+) name="([^"]*)" kind=(\S+) state=(\S+)', line)
            if m:
                rows[m[2]] = (int(m[1]), m[3], m[4])
        return rows

    def admit(self, name, *words):
        self.cli("source", "admit", name, *words)
        return self.sources()[name][0]


def child(args, log="children.log", **more):
    p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=open(WORK + "/" + log, "a"), stderr=subprocess.STDOUT, start_new_session=True, **more)
    CHILDREN.append(p)
    return p


def srt_sender(at, source_file, passphrase=""):
    """FFmpeg's listener serves one caller and ends with it, so it is started again."""
    send = 'ffmpeg -v error -re -stream_loop -1 -i "$1" -c copy -f mpegts "srt://127.0.0.1:$2?mode=listener&latency=120000$3"'
    return child(["sh", "-c", "while :; do %s; sleep 0.2; done" % send, "sender", source_file, str(at), "&pbkeylen=16&passphrase=" + passphrase if passphrase else ""])


def truck(st, name, login=""):
    """Another SRT sender, admitted: the ID of its admission."""
    at = port(socket.SOCK_DGRAM)
    srt_sender(at, WORK + "/srt.mp4", PLANTED if login else "")
    if login:
        file = WORK + "/station/" + login + ".json"
        with os.fdopen(os.open(file, os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
            json.dump({"version": 1, "address": "srt://127.0.0.1:%d" % at, "passphrase": PLANTED}, f)
        st.admit(login, "login", file)
        return st.admit(name, "network", "srt://127.0.0.1:%d" % at, "login=" + login, "retries=100")
    return st.admit(name, "network", "srt://127.0.0.1:%d" % at, "retries=100")


def omt_sender(at):
    """The probe sends for two minutes at most, so it is started again and again."""
    send = '"$1" send --port "$2" --width 640 --height 360 --seconds 120'
    return child(["sh", "-c", "while :; do %s; sleep 0.2; done" % send, "sender", BIN + "/freemix-omt-probe", str(at)])


def prepare(st):
    os.makedirs(WORK + "/station", 0o700)
    os.makedirs(WORK + "/media/later")
    os.makedirs(WORK + "/other")
    movie(WORK + "/media/counter.mp4", 1, 400 if MODE == "show" else 60)
    movie(WORK + "/other/secret.mp4", 5, 2)
    # Made before the show: an encoder beside it would take its processors.
    movie(WORK + "/clip.mp4", 2, 60)
    movie(WORK + "/srt.mp4", 3, 60)
    st.start()


def playing(st, number):
    row = st.input(number)
    return row is not None and row["state"] == "playing"


def show():
    say("  %d processors, load %s" % (os.cpu_count(), os.getloadavg()))
    st = Station()
    prepare(st)
    first = st.admit("Counter", "files", WORK + "/media/counter.mp4")
    need(first == 1, "a file is admitted by an Admin")
    st.cli("input", "import", "21~Counter~%s/media/counter.mp4" % WORK, "--timeout-ms", "30000")
    st.until("the counter plays", lambda: playing(st, 21))
    take(st, 21)
    st.cli("record", "start", "1", "--wait", "--timeout-ms", "20000")
    marks = []

    def mark(what):
        now = st.media()
        row = [i for i in now["inputs"] if i["input"] == 21][0]
        marks.append((what, now["destinations"][0]["accepted"], row["underruns"], row["dropped"], busy(), time.time()))

    time.sleep(2)
    # ---- refused
    r = st.cli("source", "admit", "Mine", "sound", "k", role="OPERATOR", ok=False)
    need(r.returncode != 0 and "Mine" not in st.sources(), "an Operator's admission is refused", r.stderr)
    r = st.cli("source", "admit", "Secret", "files", WORK + "/other/secret.mp4", ok=False)
    need(r.returncode != 0 and "outside the folders" in r.stderr, "a path outside the launch's folders is refused", r.stderr)
    os.symlink(WORK + "/other", WORK + "/media/link")
    r = st.cli("source", "admit", "Link", "files", WORK + "/media/link/secret.mp4", ok=False)
    need(r.returncode != 0 and "outside the folders" in r.stderr, "and so is a link that leads out", r.stderr)
    r = st.cli("input", "import", "40~X~%s/media/later/clip.mp4" % WORK, ok=False)
    need(r.returncode != 0 or "refused" in r.stdout, "a file that is not admitted yet is not imported", r.stdout + r.stderr)
    r = st.cli("input", "add", "40", "X", "network:srt://127.0.0.1:9", ok=False)
    need(r.returncode != 0, "an address that is not admitted makes no input", r.stderr)
    # ---- a file made during the show
    mark("quiet")
    time.sleep(10)
    mark("file")
    shutil.copy(WORK + "/clip.mp4", WORK + "/media/later/clip.mp4")
    st.admit("Clips", "files", WORK + "/media/later")
    st.cli("input", "import", "22~Clip~%s/media/later/clip.mp4" % WORK, "--timeout-ms", "30000")
    st.until("the new file plays", lambda: playing(st, 22))
    visit(st, 22)
    # ---- SRT
    mark("srt")
    srt = truck(st, "Truck", "van-login")
    st.cli("input", "add", "23", "Truck", "admission:%d" % srt)
    st.until("the SRT sender plays", lambda: playing(st, 23))
    visit(st, 23)
    # ---- OMT
    at = port()
    omt_sender(at)
    time.sleep(0.5)
    mark("omt")
    omt = st.admit("Guest", "omt", "127.0.0.1:%d" % at)
    st.cli("input", "add", "24", "Guest", "admission:%d" % omt)
    st.until("the OMT sender plays", lambda: playing(st, 24))
    visit(st, 24)
    mark("steady")
    time.sleep(10)
    # ---- replace, close, batch
    mark("replace")
    st.cli("input", "replace", "22", "admission:%d" % truck(st, "Van"))
    st.until("a replaced input plays its new source", lambda: playing(st, 22) and st.input(22)["kind"] != "media")
    mark("close")
    st.cli("input", "close", "24")
    st.until("a closed input lets its source go", lambda: not playing(st, 24))
    st.cli("input", "categories", "1~Remotes")
    drone = truck(st, "Drone")
    with open(WORK + "/list.csv", "w") as f:
        f.write("id,name,source,category,color\n")
        f.write(",Truck copy,admission:%d,Remotes,teal\n,From disk,%s/media/later/clip.mp4,,\n" % (drone, WORK))
        for i in range(8):
            f.write('30%d,"Bars, %d",bars:%d,,orange\n' % (i, i, 300 + i))
    mark("batch")
    out = st.cli("input", "batch", WORK + "/list.csv", "--json", "--timeout-ms", "30000").stdout
    ids = json.loads(out)["inputs"]
    need(len(ids) == 10, "ten inputs of a list are one edit", out)
    st.until("the file and the stream of the list play", lambda: playing(st, ids[0]) and playing(st, ids[1]))
    with open(WORK + "/bad.csv", "w") as f:
        f.write("name,source\nGood,bars\nBad,admission:99\n")
    r = st.cli("input", "batch", WORK + "/bad.csv", ok=False)
    need(r.returncode != 0 and "Good" not in st.cli("input", "list").stdout, "a list with one bad row adds nothing", r.stderr)
    # ---- revoke
    mark("revoke")
    st.cli("source", "revoke", omt)
    need("Guest" not in st.sources(), "a revoked source is gone")
    need(st.cli("input", "reopen", "24", ok=False).returncode != 0, "and its input cannot be opened again")
    time.sleep(3)
    mark("end")
    before = st.cli("input", "list").stdout
    st.cli("record", "stop", "1", "--wait", "--timeout-ms", "30000")
    time.sleep(1)
    # ---- the login, everywhere, before a clean stop folds the journal into project.json
    # The daemon may have written its journal anew before that; the changes up to then are in project.json already, and only their receipts are left here.
    seen, places = {}, []
    for folder, _, found in os.walk(st.show):
        for name in found:
            seen[name] = open(folder + "/" + name, "rb").read()
            if b"Truck copy" in seen[name]: places.append(name)
    for pid in tree(st.proc.pid)[4] + [st.proc.pid]:
        for name in ("cmdline", "environ"):
            try:
                seen["%s of %d" % (name, pid)] = open("/proc/%d/%s" % (pid, name), "rb").read()
            except OSError:
                pass
    seen["station file"] = open(WORK + "/station/admissions.json", "rb").read()
    seen["log"] = open(WORK + "/daemon.log", "rb").read()
    seen["media status"] = json.dumps(st.media()).encode()
    for role in ("ADMIN", "OPERATOR"):
        r = st.cli("source", "--json", role=role)
        seen["sources for " + role] = (r.stdout + r.stderr).encode()
    need("journal.log" in seen and set(places) & {"journal.log", "project.json"} and len(seen) > 12, "the journal and %d more places are read; the copied input is in %s" % (len(seen) - 1, " and ".join(sorted(places)) or "none"))
    need(not [n for n, d in seen.items() if PLANTED.encode() in d], "the passphrase of a login is in none of them", [n for n, d in seen.items() if PLANTED.encode() in d])
    need(b"srt://" not in seen["sources for OPERATOR"] and b"srt://" in seen["sources for ADMIN"], "only the Admin sees an address in the list", [seen["sources for OPERATOR"][:700], seen["sources for ADMIN"][:900]])
    # ---- the recording
    counts = [c for f in film_parts(WORK + "/rec/take%d.mp4" % st.starts) for c in read_counts(f)]
    judge(counts, marks)
    # ---- restart
    st.stop()
    say("  " + " ".join(re.findall(r"recorder \d+: [^\n]*", st.tail())[-2:]))
    st.start()
    need({k: v[2] for k, v in st.sources().items()} == {"Counter": "ready", "Clips": "ready", "Truck": "ready", "van-login": "ready", "Van": "ready", "Drone": "ready"}, "a restart restores the admitted sources", st.sources())
    strip = lambda t: re.sub(r"revision=\d+| (offline=\S+|preparing=true|frozen=\S+)", "", t)
    old, now = strip(before).splitlines(), strip(st.cli("input", "list").stdout).splitlines()
    need(now == old, "and the inputs as they were", [r for r in zip(old, now) if r[0] != r[1]] or (len(old), len(now)))
    st.until("and they play again", lambda: all(playing(st, i) for i in (21, 22, 23, ids[0], ids[1])))
    st.stop()
    text = open(WORK + "/daemon.log").read()
    need("srt://" not in text and PLANTED not in text and all(t not in text for t in TOKENS.values()), "the log names no address and no token")
    need(os.stat(WORK + "/station/admissions.json").st_mode & 0o077 == 0, "the station's file is the owner's only")


def take(st, number):
    """Preview and cut, as an operator's page does."""
    for kind, body in (("preview", {"input": number}), ("cut", {})):
        body["idempotency_key"] = "admit-" + secrets.token_hex(8)
        q = urllib.request.Request("http://127.0.0.1:%d/api/switch/%s" % (st.http, kind), data=json.dumps(body).encode(), method="POST",
                                   headers={"Authorization": "Bearer " + TOKENS["OPERATOR"], "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(q, timeout=5) as r:
                r.read()
        except urllib.error.HTTPError as e:
            if e.code == 409 and kind == "preview":
                continue  # a cut swaps the buses, so it is there already
            raise SystemExit("  %s %s: %d %s" % (kind, number, e.code, e.read()[:300]))


def visit(st, number):
    take(st, number)
    time.sleep(1.5)
    take(st, 21)
    time.sleep(1)


def busy():
    """Processor time used and there, of the whole machine."""
    t = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return sum(t) - t[3] - t[4], sum(t)


def judge(counts, marks):
    """The running source's counter must move by one with every recorded frame,
    all through the recording, also across the times when it is off air."""
    say("  %d frames recorded; of them by source %s" % (len(counts), {k: sum(1 for c in counts if (c and c[0]) == k) for k in (1, 2, 3, None)}))
    for source, name in ((2, "the new file"), (3, "the SRT sender"), (None, "the OMT sender")):
        need(sum(1 for c in counts if (c and c[0]) == source) > 20, "%s was on Program" % name)
    offsets, steps, last = {}, [], None
    for i, c in enumerate(counts):
        if not c or c[0] != 1:
            continue
        off = (i - c[1]) % 65536
        if last is not None and off != last:
            near = ([m[0] for m in marks if m[1] <= i + 5] or ["start"])[-1]
            steps.append((i, (off - last + 32768) % 65536 - 32768, near))
        last = off
        offsets[off] = offsets.get(off, 0) + 1
    for a, b in zip(marks, marks[1:]):
        say("  %-8s %5.1f s, %4d frames: %3d repeats or drops seen, source late %d, dropped %d, machine %d%% busy" % (
            a[0], b[5] - a[5], b[1] - a[1], sum(abs(n) for _, n, w in steps if w == a[0]), b[2] - a[2], b[3] - a[3], 100 * (b[4][0] - a[4][0]) // max(1, b[4][1] - a[4][1])))
    need(not steps, "no Program frame of the running source was dropped or repeated", steps[:12])


def tree(pid):
    """KiB of memory, descriptors and threads of the daemon, and all its descendants."""
    parents = {}
    for p in os.listdir("/proc"):
        if p.isdigit():
            try:
                parents.setdefault(int(open("/proc/%s/stat" % p).read().rsplit(")", 1)[1].split()[1]), []).append(int(p))
            except (OSError, IndexError):
                pass
    kids, todo = [], [pid]
    while todo:
        got = parents.get(todo.pop(), [])
        kids += got
        todo += got
    s = open("/proc/%d/status" % pid).read()
    return int(re.search(r"VmRSS:\s+(\d+)", s)[1]), len(os.listdir("/proc/%d/fd" % pid)), int(re.search(r"Threads:\s+(\d+)", s)[1]), len(kids), kids


def soak(seconds, seed):
    rnd = random.Random(seed)
    st = Station()
    prepare(st)
    shutil.copy(WORK + "/media/counter.mp4", WORK + "/media/later/clip.mp4")
    st.admit("Counter", "files", WORK + "/media/counter.mp4")
    clips = st.admit("Clips", "files", WORK + "/media/later")
    a, b = port(socket.SOCK_DGRAM), port()
    srt_sender(a, WORK + "/srt.mp4")
    omt_sender(b)
    st.cli("input", "import", "21~Counter~%s/media/counter.mp4" % WORK, "--timeout-ms", "30000")
    st.until("the counter plays", lambda: playing(st, 21))
    take(st, 21)
    st.cli("input", "categories", "1~Remotes", "2~Files")
    st.cli("record", "start", "1", "--wait", "--timeout-ms", "20000")
    live, open_ids, done, refused, samples = {}, {}, {}, 0, []
    fresh = 100

    def edit(what, *words, ok=False, **more):
        nonlocal refused
        r = st.cli(*words, ok=ok, **more)
        if r.returncode:
            refused += 1
        else:
            done[what] = done.get(what, 0) + 1
        return r.returncode == 0

    def rest():
        """The same small show each time, so that samples can be compared."""
        for i in list(open_ids):
            if st.cli("input", "remove", i, ok=False).returncode:
                st.status()["desired_program"] == 21 or take(st, 21)
                st.preview(1)
                st.cli("input", "remove", i)
            del open_ids[i]
        for name in list(live):
            st.cli("source", "revoke", live.pop(name))
        time.sleep(6)
        return tree(st.proc.pid)

    start = time.time()
    due = start
    while time.time() - start < seconds:
        if st.proc.poll() is not None:
            raise SystemExit("the daemon ended: " + st.tail())
        if time.time() >= due:
            row = rest()
            samples.append(row)
            say("  %5d s: %d MiB, %d descriptors, %d threads, %d children, %s" % (time.time() - start, row[0] // 1024, *row[1:4], st.media()["destinations"][0]["state"]))
            due += max(60, seconds / 15)
        do = rnd.choice(["admit", "add", "add", "copy", "order", "group", "color", "name", "pause", "resume", "close", "reopen", "replace", "remove", "revoke", "batch", "import", "undo", "redo", "take"])
        some = rnd.choice(sorted(open_ids)) if open_ids else None
        ready = [live[n] for n in sorted(live)]
        if do == "admit" and len(live) < 2:
            name = "Truck" if "Truck" not in live else "Guest"
            words = ("network", "srt://127.0.0.1:%d" % a, "retries=100") if name == "Truck" else ("omt", "127.0.0.1:%d" % b)
            if edit(do, "source", "admit", name, *words):
                live[name] = st.sources()[name][0]
        elif do == "revoke" and live and rnd.random() < 0.5:
            name = rnd.choice(sorted(live))
            edit(do, "source", "revoke", live.pop(name), ok=True)
        elif do in ("add", "copy", "batch", "import") and len(open_ids) < 8:
            fresh += 3
            if do == "add" and ready:
                if edit(do, "input", "add", fresh, "In %d" % fresh, "admission:%d" % rnd.choice(ready)):
                    open_ids[fresh] = 1
            elif do == "copy" and some:
                if edit(do, "input", "duplicate", some, fresh):
                    open_ids[fresh] = 1
            elif do == "import":
                if edit(do, "input", "import", "%d~In %d~%s/media/later/clip.mp4" % (fresh, fresh, WORK), "--timeout-ms", "30000"):
                    open_ids[fresh] = 1
            elif do == "batch":
                with open(WORK + "/list.json", "w") as f:
                    json.dump([{"id": fresh, "name": "In %d" % fresh, "source": "bars", "category": "Files"},
                               {"id": fresh + 1, "name": "In %d" % (fresh + 1), "source": "admission:%d" % rnd.choice(ready) if ready else "bars"}], f)
                if edit(do, "input", "batch", WORK + "/list.json", "--timeout-ms", "30000"):
                    open_ids[fresh] = open_ids[fresh + 1] = 1
        elif some and do in ("group", "color", "name", "pause", "resume", "close", "reopen", "replace", "remove"):
            words = {"group": ("category", some, rnd.choice(["1", "2", "-"])), "color": ("color", some, rnd.choice(["red", "teal", "-"])), "name": ("rename", some, "In %d %d" % (some, rnd.randrange(1000))),
                     "replace": ("replace", some, "admission:%d" % rnd.choice(ready) if ready else "bars")}.get(do, (do, some))
            if edit(do, "input", *words) and do == "remove":
                del open_ids[some]
        elif do == "order":
            ids = [int(x) for x in re.findall(r"^input id=(\d+)", st.cli("input", "list").stdout, re.M)]
            rnd.shuffle(ids)
            edit(do, "input", "reorder", *ids)
        elif do in ("undo", "redo"):
            edit(do, do)
            now = [int(x) for x in re.findall(r"^input id=(\d+)", st.cli("input", "list").stdout, re.M)]
            open_ids.clear()
            open_ids.update({i: 1 for i in now if i >= 100})
        elif do == "take" and some:
            if playing(st, some):
                take(st, some)
                time.sleep(0.3)
                done[do] = done.get(do, 0) + 1
            if st.status()["desired_program"] != 21:
                take(st, 21)
    row = rest()
    samples.append(row)
    say("  %5d s: %d MiB, %d descriptors, %d threads, %d children" % (time.time() - start, row[0] // 1024, *row[1:4]))
    say("  edits %s; refused by a rule %d" % (json.dumps(done, sort_keys=True), refused))
    media = st.media()
    need(sorted(r["input"] for r in media["inputs"]) == [21], "every other input's generation is retired", media["inputs"])
    state = media["destinations"][0]["state"]
    say("  the recorder is %s after %d frames" % (state, media["destinations"][0]["accepted"]))
    settled = samples[2:] or samples
    for k, name, slack in ((1, "descriptors", 3), (2, "threads", 2), (3, "child processes", 0)):
        need(samples[-1][k] <= max(s[k] for s in settled[:3]) + slack, "%s are flat" % name, [s[k] for s in samples])
    need(samples[-1][0] <= max(s[0] for s in settled[:3]) * 1.10, "memory is flat", [s[0] for s in samples])
    if state == "recording":
        st.cli("record", "stop", "1", "--wait", "--timeout-ms", "30000")
    st.stop()


try:
    show() if MODE == "show" else soak(int(sys.argv[4]), int(sys.argv[5]))
finally:
    for p in CHILDREN:
        try:
            os.killpg(p.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        p.wait()
