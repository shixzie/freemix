"""The story behind ws_control.sh."""
import base64, json, os, re, secrets, signal, socket, struct, subprocess, sys, time, urllib.request

DAEMON, WORK, RUNS = sys.argv[1], sys.argv[2], int(sys.argv[3])
KEYS = {r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")}
MOST = 16       # MAX_WEB_SESSIONS


def check(name, good, detail=""):
    print("%s %s%s" % ("ok  " if good else "FAIL", name, ": %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        raise SystemExit(1)


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Ws:
    def __init__(self, at, token, origin=None, extra=b""):
        self.s = socket.create_connection(("127.0.0.1", at), 5)
        own = "http://127.0.0.1:%d" % at
        bearer = base64.urlsafe_b64encode(token.encode()).decode().rstrip("=")
        self.s.sendall(("GET /v1/control HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\nOrigin: %s\r\n"
                        "Sec-WebSocket-Protocol: freemix.control.v1, freemix.bearer.%s\r\n\r\n" % (at, origin or own, bearer)).encode() + extra)
        self.rest = b""
        while b"\r\n\r\n" not in self.rest:
            got = self.s.recv(65536)
            if not got:
                break
            self.rest += got
        head, _, self.rest = self.rest.partition(b"\r\n\r\n")
        self.head = head.decode()
        self.status = int(self.head.split()[1]) if head else 0

    @staticmethod
    def frame(value, code=1):
        body = value.encode()
        size = struct.pack("!B", 128 | len(body)) if len(body) < 126 else struct.pack("!BH", 254, len(body))
        key = secrets.token_bytes(4)
        return bytes([128 | code]) + size + key + bytes(b ^ key[i % 4] for i, b in enumerate(body))

    def need(self, n):
        while len(self.rest) < n:
            got = self.s.recv(65536)
            if not got:
                raise EOFError
            self.rest += got
        out, self.rest = self.rest[:n], self.rest[n:]
        return out

    def next(self):
        """(opcode, message)"""
        whole = b""
        while True:
            a, b = self.need(2)
            n = b & 127
            n = struct.unpack("!H", self.need(2))[0] if n == 126 else struct.unpack("!Q", self.need(8))[0] if n == 127 else n
            whole += self.need(n)
            if a & 15:
                code = a & 15
            if a & 128:
                return code, whole

    def until(self, name):
        """The next message of this name, however it is wrapped."""
        end, seen = time.time() + 5, []
        while time.time() < end:
            code, body = self.next()
            if code != 1:
                continue
            for line in body.decode().splitlines():
                value = json.loads(line)
                kind = value.get("kind") or next(iter(value.get("Server", {}).get("0", value)))
                if kind.replace("_", "").lower() == name:
                    return line
                seen.append(kind)
        check("a %s arrives" % name, False, seen[:20])

    def hello(self, role="Operator", client="Web"):
        self.s.sendall(self.frame(line({"Handshake": {"0": {"protocol": VERSION, "build": "0.1.0", "client_type": client,
                                                          "desired_role": role, "resume_cursor": None}}})))
        return self.until("handshakeresponse")

    def cut(self, n):
        self.s.sendall(self.frame(line({"Command": {"0": {"protocol": VERSION, "id": n, "idempotency_key": n, "payload": "Cut",
                                                         "expected_revision": None, "deadline_ms": None}}})))
        return self.until("commandresult")

    def close(self):
        self.s.close()


def line(client):
    return json.dumps({"Client": {"0": client}}, separators=(",", ":")) + "\n"


with open("pkgs/protocol/version.blood") as f:
    text = f.read()
VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text).group(1)) for k in ("major", "minor")}


def revision(at):
    q = urllib.request.Request("http://127.0.0.1:%d/api/status" % at, headers={"Authorization": "Bearer " + KEYS["viewer"]})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)["revision"]


def run(n):
    d = "%s/ws%d" % (WORK, n)
    os.makedirs(d, 0o700)
    at = port()
    env = dict(os.environ, HOME=d, FREEMIX_OPERATOR_TOKEN=KEYS["operator"], FREEMIX_VIEWER_TOKEN=KEYS["viewer"], FREEMIX_ADMIN_TOKEN=KEYS["admin"])
    log = open(d + "/log", "w")
    p = subprocess.Popen([DAEMON, "serve", d + "/s.freemix", "--sim", "--port", str(at), "--control-listen", "127.0.0.1:%d" % port()], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    try:
        end = time.time() + 30
        while True:
            try:
                revision(at)
                break
            except OSError:
                if time.time() > end or p.poll() is not None:
                    check("the daemon starts", False, open(d + "/log").read()[-800:])
                time.sleep(0.05)
        t = time.time()
        a = Ws(at, KEYS["operator"])
        check("an operator is let in", a.status == 101 and "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=" in a.head, a.head.splitlines()[0])
        a.hello()
        check("the handshake is answered", True, "%d ms after connecting" % ((time.time() - t) * 1000))
        before = revision(at)
        a.cut("ws-cut-1")
        check("a command is accepted", revision(at) == before + 1)
        b = Ws(at, KEYS["admin"])
        check("an administrator is let in, as before", b.status == 101 and "Admin" in b.hello("Admin"))
        # What a client sends right behind its request must not get lost.
        c = Ws(at, KEYS["operator"], extra=Ws.frame(line({"Handshake": {"0": {"protocol": VERSION, "build": "0.1.0", "client_type": "Web",
                                                                             "desired_role": "Operator", "resume_cursor": None}}})))
        check("a hello sent with the request is kept", c.status == 101 and c.until("handshakeresponse"), "")
        no = Ws(at, "x" * 64)
        check("a wrong token gets 401", no.status == 401)
        no = Ws(at, KEYS["operator"], origin="http://evil.test")
        check("a foreign page gets 403", no.status == 403)
        for w in (b, c):
            w.close()
        time.sleep(0.5)
        house = [a]
        while len(house) < MOST:
            w = Ws(at, KEYS["operator"])
            if w.status != 101:
                break
            house.append(w)
        check("there is room for %d sessions" % MOST, len(house) == MOST, len(house))
        no = Ws(at, KEYS["operator"])
        check("one more gets 503 and is told when to retry", no.status == 503 and "retry-after: 1" in no.head.lower())
        for w in house[1:]:
            w.hello()
        check("every one of them gets a session", True)
        for w in house[1:]:
            w.close()
        time.sleep(0.5)
        w = Ws(at, KEYS["operator"])
        check("clients that vanish make room", w.status == 101 and w.hello() != "")
        took = []
        for i in range(30):
            t = time.time()
            a.cut("ws-many-%d" % i)
            took.append((time.time() - t) * 1000)
        check("30 commands are answered", True, "median %.0f ms, slowest %.0f ms" % (sorted(took)[15], max(took)))
        # One that is still at the door must not hold the daemon up.
        last = Ws(at, KEYS["operator"])
        t = time.time()
        p.send_signal(signal.SIGTERM)
        code = p.wait(15)
        check("the daemon stops with sessions open", code == 0, "%.2f s" % (time.time() - t))
        bye = None
        try:
            while True:
                kind, body = a.next()
                if kind == 8:
                    bye = struct.unpack("!H", body[:2])[0]
                    break
        except (EOFError, OSError):
            pass
        check("and says goodbye", bye == 1001, bye)
        try:
            while last.s.recv(65536):
                pass
            ended = True
        except ConnectionResetError:
            ended = True
        except OSError:
            ended = False
        check("the last one's socket is closed too", ended)
        said = open(d + "/log").read()
        check("no token reaches the log", not any(k in said for k in KEYS.values()))
    finally:
        if p.poll() is None:
            p.kill()
            p.wait()


for n in range(RUNS):
    run(n)
