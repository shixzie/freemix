"""What a token opens at a real daemon, and how much of it one token or one client can take.

usage: hostile_tokens.py        (FM_BIN, FM_WORK)
"""
import http.client, json, os, re, signal, socket, ssl, stat, subprocess, sys, threading, time, urllib.parse
import daemon_log
import hostile_ports as ports
import hostile_wire as wire

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
bad = []


def check(name, ok, seen=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, "" if ok else ": %s" % str(seen)[:500]), flush=True)
    if not ok: bad.append(name)


def finish():
    if bad: sys.exit("FAIL " + ", ".join(bad))
    print("PASS hostile tokens")


# ---------------------------------------------------------------- a daemon that was given no tokens
def bare():
    home, bundle = WORK + "/bare", WORK + "/bare.freemix"
    os.makedirs(home, mode=0o700)
    clean = dict({k: v for k, v in os.environ.items() if not k.startswith(("FREEMIX", "XDG_"))}, HOME=home)
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL, env=clean)
    port, door = ports.free(), ports.free()
    said = open(WORK + "/bare.log", "wb")
    child = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--sim", "--port", str(port), "--control-listen", "127.0.0.1:%d" % door], stdin=subprocess.DEVNULL, stdout=said, stderr=said, env=clean)

    def ask(token):
        c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            c.request("GET", "/api/status", headers={"Authorization": "Bearer " + token})
            return c.getresponse().status
        finally: c.close()

    end, up = time.monotonic() + 30, None
    while up is None and time.monotonic() < end and child.poll() is None:
        try: up = ask("nobody")
        except OSError: time.sleep(0.2)
    named = re.compile(r"tokens?[^\n]*?(/[^\s]+)")
    log = daemon_log.wait(WORK + "/bare.log", lambda text: named.search(text) or up is None)
    if up is None:
        check("a daemon without tokens starts", False, log[-600:])
        return
    seen = [ask(t) for t in ("dev-token", "dev-viewer-token")]
    check("a well-known token opens nothing over HTTP", seen == [401, 401], seen)
    held = []
    for token in ("dev-token", "dev-viewer-token"):
        try:
            c = wire.Control(door, token, role="Operator", timeout=5)
            held.append(c.hello[0])
            c.close()
        except (OSError, wire.Gone, TimeoutError): held.append("closed")
    check("a well-known token opens nothing at the control port", held == ["closed", "closed"], held)
    where, keys = named.search(log), {}
    if not where or not os.path.isfile(where.group(1)):
        check("it says where its own tokens are", False, log[-600:])
    else:
        path = where.group(1)
        mode, folder = stat.S_IMODE(os.stat(path).st_mode), stat.S_IMODE(os.stat(os.path.dirname(path)).st_mode)
        check("the file and its folder are for the owner only", mode == 0o600 and folder & 0o077 == 0, (oct(mode), oct(folder)))
        rows = json.load(open(path))
        keys = {k: v for k, v in rows.items() if k in ("operator", "viewer", "admin")}
        check("the tokens in it work", ask(keys["operator"]) == 200 and ask(keys["viewer"]) == 200)
        check("they are long and different", len(set(keys.values())) == len(keys) and all(len(v) >= 32 for v in keys.values()))
    child.send_signal(signal.SIGTERM)
    child.wait(20)
    # The daemon writes its log through a queue: only after its end is it known what does not stand there.
    if keys: check("their values are not in the log", not [v for v in keys.values() if v in open(WORK + "/bare.log", errors="replace").read()])


bare()

# ---------------------------------------------------------------- the whole daemon
show = ports.Show()
WEB, DOOR = show.port["web"], show.port["control"]
HOST = "127.0.0.1:%d" % WEB
loose = ssl.create_default_context()
loose.check_hostname, loose.verify_mode = False, ssl.CERT_NONE


def web(method, path, body=None, headers=None, where="127.0.40.1"):
    c = http.client.HTTPSConnection("127.0.0.1", WEB, timeout=10, context=loose, source_address=(where, 0))
    try:
        c.request(method, path, body, dict({"Host": HOST}, **(headers or {})))
        r = c.getresponse()
        return r.status, r.read(), r.headers
    finally: c.close()


def frame():
    for _ in range(5):
        try: return show.status()["frame"]
        except (OSError, http.client.HTTPException, ValueError): time.sleep(0.3)
    return -1


def deep(value, name):
    if isinstance(value, dict) and value.get(name): return value[name]
    rows = value.values() if isinstance(value, dict) else value if isinstance(value, list) else []
    return next((got for got in (deep(r, name) for r in rows) if got), None)


def knock(token):
    """What the control port says to a token on its own: how it ends, and the bytes."""
    s = socket.create_connection(("127.0.0.1", DOOR), timeout=5)
    out, began = b"", time.monotonic()
    try:
        s.sendall(b"Bearer " + token.encode() + b"\n")
        s.settimeout(1)
        while True:
            part = s.recv(65536)
            if not part: return "closed", out
            out += part
    except socket.timeout: return "open", out
    except OSError: return "closed", out
    finally: s.close()


# ---------------------------------------------------------------- a paired device at the control port
desk = wire.Control(DOOR, show.keys["ADMIN"], role="Admin", timeout=20)
for role in ("Viewer", "Operator"):
    desk.raw(json.dumps({"Client": {"0": {"WebAccessRequest": {"0": {"request_id": "p" + role, "action": {"Pair": {"role": role}}}}}}}).encode() + b"\n")
    code = None
    while code is None:
        kind, body = desk.answer(10)
        if kind == "Error": sys.exit("FAIL no pairing: %s" % body)
        code = deep(body, "link_code")
    status, body, heads = web("POST", "/v1/pair", urllib.parse.urlencode({"code": code, "name": "tablet"}), {"Content-Type": "application/x-www-form-urlencoded", "Origin": "https://" + HOST})
    if status != 200: sys.exit("FAIL pairing answers %s %s" % (status, body[:200]))
    token = deep(json.loads(body), "token")
    if not token: sys.exit("FAIL no token in %s" % body[:300])
    status, body, _ = web("GET", "/v1/whoami", None, {"Authorization": "Bearer " + token})
    check("a paired %s device is known on the web" % role, status == 200 and b"device" in body, (status, body[:200]))
    seen, wrong = knock(token), knock("w" * len(token))
    check("a paired %s device's token gets a wrong token's answer at the control port" % role, seen == wrong == ("closed", b""), (seen, wrong))
desk.close()


# ---------------------------------------------------------------- one token among others
class Press:
    """`count` threads that open sessions with one token as fast as they can; `hold` keeps each as long as it lasts."""
    def __init__(self, token, count, hold):
        self.token, self.hold, self.over, self.opened, self.held = token, hold, False, 0, []
        self.crew = [threading.Thread(target=self.run, daemon=True) for _ in range(count)]
        for t in self.crew: t.start()

    def run(self):
        while not self.over:
            try:
                c = wire.Control(DOOR, self.token, role="Admin", timeout=5)
                if c.hello[0] != "HandshakeResponse":
                    c.close()
                    continue
                self.opened += 1
                if not self.hold:
                    c.close()
                    continue
                self.held.append(c)
                while not self.over: c.told(0.5)
            except (OSError, wire.Gone, TimeoutError): time.sleep(0.01)

    def end(self):
        self.over = True
        for t in self.crew: t.join(10)
        for c in self.held: c.close()


def arrive(role):
    """How long a client waits that does as it is told; `refused` counts the times it is sent away."""
    began, refused = time.monotonic(), 0
    while time.monotonic() - began < 15:
        try:
            c = wire.Control(DOOR, show.keys[role], role=role.title(), timeout=5)
            told = json.dumps(c.hello)
            c.close()
            if c.hello[0] == "HandshakeResponse" and "Rejected" not in told: return round(time.monotonic() - began, 2), refused
        except (OSError, wire.Gone, TimeoutError): pass
        refused += 1
        time.sleep(0.05)
    return 15.0, refused


for name, token, hold in (("opens sessions without end", "VIEWER", False), ("holds every session it gets", "VIEWER", True), ("holds every session it gets", "OPERATOR", True)):
    press = Press(show.keys[token], 40, hold)
    time.sleep(3)
    first, began = frame(), time.monotonic()
    roles = ("OPERATOR", "ADMIN") if token == "VIEWER" else ("ADMIN",)
    seen = {r: [arrive(r) for _ in range(10)] for r in roles}
    time.sleep(3)
    rate = (frame() - first) / (time.monotonic() - began)
    press.end()
    for r in roles:
        check("a %s token that %s does not send the %s away" % (token.lower(), name, r.lower()), all(w < 1 and n == 0 for w, n in seen[r]), (seen[r], "opened %d" % press.opened))
    check("the show goes on meanwhile (%s, %s)" % (token.lower(), name), rate > 24, "%.1f frames/s" % rate)
    time.sleep(6)


# ---------------------------------------------------------------- vMix clients
def vmix(where="127.0.0.1"):
    s = socket.create_connection(("127.0.0.1", show.port["vmix"]), timeout=5, source_address=(where, 0))
    s.settimeout(3)
    try: return s if s.recv(200).startswith(b"VERSION OK") else None
    except OSError: return None


def dead(s):
    try:
        s.settimeout(0.05)
        while True:
            if not s.recv(4096): return True
    except socket.timeout: return False
    except OSError: return True


lamp, poller = vmix(), vmix()
if lamp and poller:
    lamp.sendall(b"SUBSCRIBE TALLY\r\n")
    poller.sendall(b"XMLTEXT vmix/version\r\n")
crowd = [vmix() for _ in range(60)]
time.sleep(1)
late = vmix()
check("60 silent vMix clients do not keep a new one out", late is not None)
check("nor push out one that waits for tally or one that asks", lamp and poller and not dead(lamp) and not dead(poller))
for s in crowd + [late]:
    if s: s.close()
time.sleep(1)
quiet = vmix()
if None in (quiet, lamp, poller): check("three clients get in", False, (quiet, lamp, poller))
else:
    began, ended = time.monotonic(), None
    while time.monotonic() - began < 75:
        poller.sendall(b"XMLTEXT vmix/version\r\n")
        time.sleep(1)
        if ended is None and dead(quiet): ended = time.monotonic() - began
    check("a vMix client that never says anything is let go within about a minute", ended is not None and 50 < ended < 70, ended)
    check("one that waits for tally and one that asks keep their connections", not dead(lamp) and not dead(poller), (dead(lamp), dead(poller)))

show.child.send_signal(signal.SIGTERM)
check("the daemon stops cleanly", show.child.wait(40) == 0)
finish()
