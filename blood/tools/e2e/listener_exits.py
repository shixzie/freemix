"""The runs behind listener_exits.sh. Linux only: it reads /proc."""
import base64, glob, json, os, secrets, signal, socket, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

DAEMON, WORK, RUNS = sys.argv[1], sys.argv[2], int(sys.argv[3])
TOKEN = secrets.token_hex(32)
WORDS = {  # what the daemon says when this listener finds its port taken
    "control": "could not bind a requested TCP, status or vMix listener",
    "vmix": "could not bind a requested TCP, status or vMix listener",
    "osc": "could not open the OSC port",
    "http": "",
}
failed = []


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def children(pid):
    found = []
    for path in glob.glob("/proc/[0-9]*/stat"):
        try:
            with open(path) as f:
                rest = f.read().rsplit(")", 1)[1].split()
        except OSError:
            continue
        if int(rest[1]) == pid:
            found.append(int(path.split("/")[2]))
    return found


def alive(pid):
    try:
        with open("/proc/%d/stat" % pid) as f:
            return f.read().rsplit(")", 1)[1].split()[0] != "Z"
    except OSError:
        return False


def listening(at):
    try:
        socket.create_connection(("127.0.0.1", at), 1).close()
        return True
    except OSError:
        return False


def web(at):
    """A WebSocket control session, let in but silent."""
    s = socket.create_connection(("127.0.0.1", at), 5)
    bearer = base64.urlsafe_b64encode(TOKEN.encode()).decode().rstrip("=")
    s.sendall(("GET /v1/control HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
               "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nOrigin: http://127.0.0.1:%d\r\n"
               "Sec-WebSocket-Protocol: freemix.control.v1, freemix.bearer.%s\r\n\r\n" % (at, at, bearer)).encode())
    if b" 101 " not in s.recv(4096).split(b"\r\n")[0]:
        raise RuntimeError("the WebSocket was refused")
    return s


def tcp(at):
    s = socket.create_connection(("127.0.0.1", at), 5)
    s.sendall(("Bearer %s\n" % TOKEN).encode())
    return s


def ended(s):
    """The daemon closed this connection."""
    s.settimeout(3)
    try:
        while s.recv(65536):
            pass
        return True
    except ConnectionError:
        return True
    except OSError:
        return False


def run(case, number):
    d = "%s/%s-%d" % (WORK, case.replace(" ", "-"), number)
    os.makedirs(d + "/home", 0o700)
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=TOKEN)
    names = ("http", "control", "vmix", "osc")
    ports = {}
    while len(set(ports.values())) < len(names):  # the system may hand out the same one twice
        ports = {name: port() for name in names}
    bad, taken = [], None
    if case in WORDS:
        # OSC is UDP, the others TCP.
        taken = socket.socket(socket.AF_INET, socket.SOCK_DGRAM if case == "osc" else socket.SOCK_STREAM)
        taken.bind(("127.0.0.1", ports[case]))
        if case != "osc":
            taken.listen(1)

    def start(extra):
        log = open(d + "/log", "a")
        return subprocess.Popen([DAEMON, "serve", d + "/s.freemix", "--port", str(ports["http"]), "--control-listen", "127.0.0.1:%d" % ports["control"],
                                 "--vmix-listen", "127.0.0.1:%d" % ports["vmix"], "--osc-listen", "127.0.0.1:%d" % ports["osc"]] + extra,
                                stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)

    def up(p):
        end = time.time() + 30
        while time.time() < end and p.poll() is None:
            if listening(ports["http"]):
                return True
            time.sleep(0.05)
        return False

    recording = case == "SIGTERM with clients"
    p = start(["--native-media", "--record-program", d + "/a.mp4", "--record-on-start"] if recording else ["--diagnostic-stop-after", "4s"] if case == "normal stop" else [])
    kids, clients = [], []
    if case in WORDS:
        want = 1
    else:
        want = 0
        if not up(p):
            bad.append("never ready")
        else:
            clients = [web(ports["http"]) for _ in range(4)] + [tcp(ports["control"]) for _ in range(6)]
            if recording:
                time.sleep(3)
                kids = children(p.pid)
                if not kids:
                    bad.append("no encoder ran")
                clients += [web(ports["http"]) for _ in range(4)]  # still at the door when the signal comes
                p.send_signal(signal.SIGTERM)
    began = time.time()
    try:
        code = p.wait(30)
    except subprocess.TimeoutExpired:
        p.kill()
        p.wait()
        code = "hung"
    took = time.time() - began
    with open(d + "/log") as f:
        text = f.read()
    if code != want:
        bad.append("exit %s" % code)
    if case in WORDS and WORDS[case] not in text:
        bad.append("does not say why")
    if TOKEN in text:
        bad.append("the token is in the log")
    open_still = sum(not ended(s) for s in clients)
    if open_still:
        bad.append("%d of %d clients were not let go" % (open_still, len(clients)))
    left = [k for k in kids if alive(k)]
    if left:
        bad.append("children left: %s" % left)
    if recording:
        r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", whole_film(d + "/a.mp4")], capture_output=True, text=True)
        if r.returncode or r.stderr.strip() or not r.stdout.strip():
            bad.append("the recording is not whole: %s" % r.stderr[:200])
    if taken:
        taken.close()
    # Nothing is held any more: the same project on the same ports.
    again = start([])
    if not up(again) or not all(listening(ports[n]) for n in ("control", "vmix")):
        bad.append("does not start again on the same ports")
    again.send_signal(signal.SIGTERM)
    try:
        if again.wait(30) != 0:
            bad.append("the second run ended with %s" % again.returncode)
    except subprocess.TimeoutExpired:
        again.kill()
        bad.append("the second run hung")
    if bad:
        failed.append(case)
        print("  FAILED %s: %s | %s" % (case, "; ".join(bad), " / ".join(text.splitlines()[-4:])[:600]), flush=True)
    return took, code, len(clients)


print("| way out | runs | exit code | clients let go | slowest, s |\n|---|---|---|---|---|", flush=True)
for case in ["normal stop", "SIGTERM with clients", "control", "vmix", "osc", "http"]:
    rows = [run(case, n) for n in range(RUNS)]
    name = case + " port taken" if case in WORDS else case
    print("| %s | %d | %s | %d | %.2f |" % (name, len(rows), "/".join(sorted({str(r[1]) for r in rows})), sum(r[2] for r in rows), max(r[0] for r in rows)), flush=True)
sys.exit(1 if failed else 0)
