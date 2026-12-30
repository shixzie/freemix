"""The launches of recordings_open.sh."""
import json, os, re, secrets, socket, subprocess, sys, time
from program_film import whole_film

BIN, DIR = os.environ["FM_BIN"], os.environ["FM_WORK"]
OWN, SPARE, NAME = DIR + "/own", DIR + "/spare", "show.mp4"
LEAF = ".freemix-record-%s.fmr" % NAME
ADMIN = secrets.token_hex(32)
# The daemon counts once a minute, and its page is a second old at most.
FOLLOWS = 120
FAILED, CHILDREN = [], []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail)[:700] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def ports(n):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


class Daemon:
    def __init__(self, n):
        self.log = "%s/launch%d.log" % (DIR, n)
        http, self.control = ports(2)
        env = dict(os.environ, HOME=DIR + "/home", FREEMIX_ADMIN_TOKEN=ADMIN, FREEMIX_OPERATOR_TOKEN=secrets.token_hex(32))
        with open(self.log, "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", DIR + "/s.freemix", "--native-media", "--port", str(http), "--control-listen", "127.0.0.1:%d" % self.control,
                                       "--record-program", OWN + "/" + NAME, "--record-fallback-dir", SPARE, "--record-on-start"],
                                      stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        CHILDREN.append(self.p)
        # With a row the launch has said all it has to say of older recordings.
        if self.until(60, lambda: self.row() is not None) is None:
            with open(self.log) as f:
                print(f.read()[-3000:])
            check("launch %d counts the open recordings" % n, False, "it ended with %s" % self.p.returncode if self.p.poll() is not None else "it runs")
            raise SystemExit(1)

    def ask(self, *words):
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *words, "--json"], capture_output=True, text=True, timeout=30, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=ADMIN))
        return json.loads(r.stdout) if r.returncode == 0 else None

    def row(self):
        page = self.ask("stats")
        return next((r.get("value") for r in page["rows"] if r["metric"] == "disk.recordings_open"), None) if page else None

    def alert(self):
        said = self.ask("alerts")
        return bool(said) and any(a["rule"] == "RecordingsOpen" for a in said["health"]["alerts"])

    def until(self, limit, good):
        """Seconds until it is so, or None."""
        begun = time.time()
        while time.time() - begun < limit and self.p.poll() is None:
            if good():
                return time.time() - begun
            time.sleep(0.3)
        return None

    def told(self):
        with open(self.log) as f:
            return re.findall(r"FREEMIXD_RECORDING_RECOVERY\t.*?status=(\w+)\tcount=(\d+)", f.read())


def recordings(*words):
    r = subprocess.run([BIN + "/freemix-cli", "recordings", *words], capture_output=True, text=True, timeout=30)
    return r.returncode, r.stdout, r.stderr.strip()


def listed(*more):
    code, out, err = recordings("list", "--json", *more, OWN, SPARE)
    check("the list answers", code == 0, err) if code else None
    return {r["name"]: r for r in json.loads(out)["recordings"]} if code == 0 else {}


def looks(folder):
    return sorted((e.name, e.stat(follow_symlinks=False).st_size, e.stat(follow_symlinks=False).st_mtime_ns) for e in os.scandir(folder)) + [os.stat(folder).st_mtime_ns]


def pictures(path):
    r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", path], capture_output=True, text=True)
    return int(r.stdout.strip() or 0) if not r.stderr else r.stderr[:200]


def cases():
    for path in (OWN, SPARE, DIR + "/home"):
        os.mkdir(path, 0o700)
    subprocess.run([BIN + "/freemix-cli", "new", DIR + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)

    first = Daemon(1)
    check("launch 1: nothing is open", first.row() == 0 and not first.alert() and first.told() == [], (first.row(), first.told()))
    time.sleep(5)
    check("what is being recorded is in use", listed().get(NAME, {}).get("state") == "in_use", listed())
    code, _, err = recordings("give-up", OWN, NAME)
    check("and cannot be given up", code == 1 and err == "error: %s is being recorded or repaired now" % NAME, err)
    first.p.kill()
    first.p.wait()
    time.sleep(2)
    whole = listed().get(NAME, {})
    check("after the crash it is open and whole", whole.get("state") == "open" and whole["missing"] == 0 and whole["pictures"] >= 90, whole)
    code, _, err = recordings("give-up", OWN, NAME)
    check("in its own folder the next launch can repair it, so it is not given up there", code == 1 and err == "error: %s can still be repaired in %s; start freemixd with this folder and it does so" % (NAME, OWN), err)

    # The disk is gone: an empty folder is in its place.
    os.rename(OWN, DIR + "/away")
    os.mkdir(OWN, 0o700)
    second = Daemon(2)
    check("launch 2: the log's last word is one open", second.told()[-1:] == [("open", "1")], second.told())
    check("the row says one", second.row() == 1, second.row())
    check("the alert stands", second.until(10, second.alert) is not None)
    before = looks(SPARE)
    seen = listed()
    lost = seen.get(NAME, {})
    check("the list says one, with its pictures missing", [r["state"] for r in seen.values()].count("open") == 1 and lost.get("state") == "open" and
          0 < lost["pictures"] == lost["missing"] == whole["pictures"], seen)
    check("looking changed nothing where the recording lies", [e for e in looks(SPARE)[:-1] if NAME in e[0]] == [e for e in before[:-1] if NAME in e[0]])
    with open(SPARE + "/" + LEAF, "rb") as f:
        kept = f.read()

    code, out, err = recordings("give-up", SPARE, NAME)
    check("it is given up", code == 0 and "recordings take-back %s %s" % (SPARE, NAME) in out, out + err)
    took = second.until(FOLLOWS, lambda: second.row() == 0 and not second.alert())
    check("the row and the alert follow without a restart", took is not None, "%.1f s" % took if took is not None else (second.row(), second.alert()))
    check("the list says so", listed().get(NAME, {}).get("state") == "given_up", listed())
    code, out, err = recordings("take-back", SPARE, NAME)
    check("it is taken back, byte for byte", code == 0 and open(SPARE + "/" + LEAF, "rb").read() == kept, err)
    took = second.until(FOLLOWS, lambda: second.row() == 1 and second.alert())
    check("and counts again", took is not None, "%.1f s" % took if took is not None else (second.row(), second.alert()))
    second.p.terminate()
    check("launch 2 ends in order", second.p.wait(60) == 0)

    # The disk is back.
    os.rename(OWN, DIR + "/other")
    os.rename(DIR + "/away", OWN)
    third = Daemon(3)
    said = dict(third.told())
    check("launch 3 repairs it and calls nothing open", said.get("recovered") == "1" and "open" not in said and "failed" not in said, third.told())
    check("the row says none", third.row() == 0 and not third.alert(), third.row())
    done = listed("--all").get(NAME, {})
    # The last fragment may have reached the disk just before the manifest that counts it.
    have = pictures(whole_film(OWN + "/" + NAME))
    check("the recording is finished and the file has the pictures that the list tells", done.get("state") == "finished" and done["missing"] == 0 and
          have == done["pictures"] and done["pictures"] >= whole["pictures"], (have, done))
    third.p.terminate()
    check("launch 3 ends in order", third.p.wait(60) == 0)


try:
    cases()
finally:
    for p in CHILDREN:
        if p.poll() is None:
            p.kill()
            p.wait()
print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)) if FAILED else "PASS recordings_open")
sys.exit(1 if FAILED else 0)
