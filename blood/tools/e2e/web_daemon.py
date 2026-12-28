"""Drives the real freemixd for the web_*.py scripts, with the answers of freemix-web-probe.

Everything goes the way an operator's would: pairing and revocation use Studio's own
control link (freemix-web-probe --admin; Studio itself runs only on macOS), freemix-cli renames and makes the title, and switching uses the HTTP API.
A stall is a stopped process, a crash is SIGKILL.
"""
import http.client, json, os, re, secrets, signal, ssl, subprocess, threading, time
from web_cdp import AGAIN, BIN, MORE, ORDERS, WORK, Failed, free_port

NAME = "mixer.local"        # what the certificate and the browser call this machine


class Daemon:
    kind, title, inputs = "daemon", 5, 5
    more_env = {}

    def __init__(self, name="daemon", tls=False, media=("--sim",)):
        self.name, self.tls, self.media = name, tls, list(media)
        self.port, self.control = free_port(), free_port()
        self.state = os.path.join(WORK, name + ".state")
        self.bundle = os.path.join(WORK, name + ".freemix")
        os.makedirs(self.state, mode=0o700, exist_ok=True)
        self.keys = {role: secrets.token_hex(32) for role in ("operator", "viewer", "admin")}
        self.hello = dict(self.keys)
        self.link, self.stalled, self.serial = None, None, 0
        self.url = "%s:%d" % ("https://" + NAME if tls else "http://127.0.0.1", self.port)
        self.start()
        self.make_title()

    def env(self, **more):
        return dict({k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}, HOME=WORK, **more)

    def start(self):
        self.log = open(os.path.join(WORK, self.name + ".err"), "ab")
        args = [os.path.join(BIN, "freemixd"), "serve", self.bundle, *self.media, "--web-listen", "127.0.0.1:%d" % self.port,
                "--control-listen", "127.0.0.1:%d" % self.control, "--web-state-dir", self.state]
        args += MORE
        if self.tls:
            args += ["--web-tls", "--web-host", NAME, "--web-host", "127.0.0.1"]
        self.child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=self.env(
            FREEMIX_OPERATOR_TOKEN=self.keys["operator"], FREEMIX_VIEWER_TOKEN=self.keys["viewer"], FREEMIX_ADMIN_TOKEN=self.keys["admin"], **self.more_env))
        end = time.monotonic() + 60
        while True:
            try:
                if self.api("GET", "/api/status", role="viewer")[0] == 200:
                    return
            except OSError:
                pass
            if self.child.poll() is not None or time.monotonic() > end:
                raise Failed("the daemon did not start: %s" % open(self.log.name).read()[-1200:])
            time.sleep(0.05)

    @property
    def ca(self):
        path = os.path.join(self.state, "web-tls", "ca", "cert.pem")
        return path if os.path.exists(path) else None

    def api(self, method, path, body=None, role="operator"):
        # One connection for all calls: the HTTPS listener limits new ones per address.
        for attempt in (0, 1):
            fresh = self.link is None
            if fresh:
                self.link = self.connect()
            try:
                self.link.request(method, path, json.dumps(body) if body is not None else None,
                                  {"Authorization": "Bearer " + self.keys[role], "Content-Type": "application/json"})
                answer = self.link.getresponse()
                text = answer.read()
                return answer.status, json.loads(text) if text[:1] in (b"{", b"[") else text
            except (OSError, http.client.HTTPException) as why:
                self.link.close()
                self.link = None
                # An idle connection may have been closed; a repeated command has the same key.
                if fresh or attempt:
                    raise OSError(str(why))

    def connect(self, source=None):
        if self.tls:
            link = http.client.HTTPSConnection("127.0.0.1", self.port, timeout=10, context=ssl.create_default_context(cafile=self.ca), source_address=source)
        else:
            link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10, source_address=source)
        return link

    def tool(self, name, *args, key="admin", variable="FREEMIX_CONTROL_TOKEN"):
        done = subprocess.run([os.path.join(BIN, name), *args], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30,
                              env=self.env(**{variable: self.keys[key]}))
        if done.returncode:
            raise Failed("%s %s: %s %s" % (name, " ".join(args)[:80], done.stdout[-600:], done.stderr[-600:]))
        return done.stdout

    def cli(self, *args, **more):
        return self.tool("freemix-cli", *args, **more)

    def admin(self, *words):
        return json.loads(self.tool("freemix-web-probe", "--admin", "127.0.0.1:%d" % self.control, *words, variable="FREEMIX_ADMIN_TOKEN"))

    def agent(self, method, values, grant=None, key="admin"):
        more = []
        if grant:
            now = self.agent("show.get", {})
            self.serial += 1
            values = dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey="web-agent-%d" % self.serial)
            more = ["--project", now["project"], "--grant", grant]
        return json.loads(self.cli("agent", "call", method, json.dumps(values), "--control", "127.0.0.1:%d" % self.control, *more, key=key))

    def make_title(self):
        self.agent("designs.create", {"title": str(self.title), "name": "Lower third", "preset": "lower_third", "width": 1920, "height": 1080}, "edit")

    def status(self):
        return self.api("GET", "/api/status", role="viewer")[1]

    def switch(self, what, body=None):
        self.serial += 1
        at = time.time_ns() // 1000
        order = dict(body or {}, idempotency_key="web-%d-%d" % (os.getpid(), self.serial))
        # 503: the project's disk is slow and the order may still be carried out. The same key asks how it ended and
        # does nothing twice. The daemon gives up after ten seconds. `at` stays the first request, so no limit gets wider.
        asked, end = 0, time.monotonic() + 12
        while True:
            code, got = self.api("POST", "/api/switch/" + what, order)
            asked += 1
            if code != 503 or time.monotonic() > end:
                break
            time.sleep(0.1)
        ORDERS[0] += 1
        if asked > 1:
            took = time.time() - at / 1e6
            AGAIN.append((took, code))
            print("NOTE %s was asked %d times in %.2f s: 503 until then, at last %d" % (what, asked, took, code), flush=True)
        self.last = (code, got)
        return at, code == 200

    def send(self, order):
        """Only a stall outlives its order."""
        what, ms = order.split()
        if what != "stall":
            raise Failed("cannot send %r" % order)
        self.child.send_signal(signal.SIGSTOP)
        self.stalled = threading.Timer(int(ms) / 1000, lambda: self.child.send_signal(signal.SIGCONT))
        self.stalled.start()

    def answer(self):
        self.stalled.join()
        return {"ok": True}

    def ask(self, order):
        words = order.split(" ", 2)
        good, more = True, {}
        if words[0] in ("cut", "preview"):
            number = int(words[1])
            if words[0] == "cut" and self.status()["realized_program"] == number:
                # Another cut would swap it out again.
                return {"ok": True, "at_us": time.time_ns() // 1000}
            if words[0] == "cut":
                # What is on Preview already is refused with 409.
                if not self.switch("preview", {"input": number})[1] and self.status()["realized_preview"] != number:
                    raise Failed("the daemon did not take %d on Preview: %s" % (number, self.last))
            at, _ = self.switch("cut") if words[0] == "cut" else self.switch("preview", {"input": number})
            more = {"at_us": at}
            if words[0] == "cut" and self.status()["realized_program"] != number:
                raise Failed("the daemon did not cut to %d: %s" % (number, self.last))
            if words[0] == "preview":
                good = self.status()["realized_preview"] == number
        elif words[0] == "rename":
            self.cli("remote", "127.0.0.1:%d" % self.control, "input", "rename", words[1], words[2])
        elif words[0] == "pair":
            made = self.admin("pair-" + words[1])
            more = {"code": made["link"], "typed": made["code"]}
            good = bool(made["link"])
        elif words[0] == "revoke":
            ids = self.admin("devices")["devices"]
            for one in ids:
                self.admin("revoke", one)
            good = bool(ids)
            more = {"revoked": len(ids)}
        elif words[0] == "state":
            now = self.status()
            more = {"revision": now["revision"], "drawn": None, "program": now["realized_program"], "preview": now["realized_preview"]}
        else:
            good = False
        if not good:
            raise Failed("the daemon refused %r" % order)
        return dict(more, ok=True)

    def enter(self, page, url, role):
        """The daemon has no graphics token: that role is a paired device."""
        if role in self.hello:
            page.sign_in(url, self.hello[role])
        else:
            page.open(url + "#pair=" + self.ask("pair " + role)["code"])
            page.signed_in()

    def cut(self):
        """From the command line, as a script would."""
        self.agent("switcher.cut", {}, "switch")

    def kill(self):
        self.child.kill()
        self.child.wait()

    def stop(self):
        """As an operator would. A daemon that does not leave is worth a line."""
        if self.child.poll() is not None:
            return
        self.child.send_signal(signal.SIGCONT)
        for sign in (signal.SIGTERM, signal.SIGINT):
            start = time.monotonic()
            self.child.send_signal(sign)
            try:
                code = self.child.wait(15)
                print("  info the daemon stopped on %s in %.2f s with code %d" % (sign.name, time.monotonic() - start, code), flush=True)
                return
            except subprocess.TimeoutExpired:
                print("  NOTE the daemon did not stop within 15 s of %s" % sign.name, flush=True)
        self.kill()
