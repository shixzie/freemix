"""Drives a real headless Chromium over the DevTools protocol, and freemix-web-probe over its standard input.

Standard library only. Shared by the web_*_chromium.py scripts.
"""
import base64, json, os, queue, re, shutil, signal, socket, struct, subprocess, sys, threading, time, urllib.request

WORK = os.environ["FM_WORK"]
BIN = os.environ["FM_BIN"]
CHECKS = [0]
UNJUDGED = []  # what a starved machine did not let the story judge; without a failure it ends with NO VERDICT and 75


class Failed(Exception):
    pass


def check(name, good, detail=""):
    if not good:
        raise Failed("%s %s" % (name, detail))
    CHECKS[0] += 1
    print("  ok   %s%s" % (name, " (%s)" % detail if detail != "" else ""), flush=True)


def wait(name, seconds, look, step=0.02):
    """The first truthy answer of `look`, and how long it took."""
    start = time.monotonic()
    last = None
    while True:
        last = look()
        took = time.monotonic() - start
        if last:
            return last, took
        if took > seconds:
            raise Failed("%s: not within %.1f s" % (name, seconds))
        time.sleep(step)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


MADE = []
MORE = []      # further options for the server, the same for the probe and the daemon


def server():
    """What FM_WEB_SERVER names: the probe, or the real daemon over HTTP or HTTPS."""
    if MADE:
        return MADE.pop()
    kind = os.environ.get("FM_WEB_SERVER", "probe")
    if kind == "probe":
        return Probe()
    import web_daemon
    return web_daemon.Daemon(tls=kind == "daemon-tls", media=os.environ.get("FM_WEB_MEDIA", "--sim").replace("@WORK@", WORK).split())


class Probe:
    """The server under test."""
    kind, tls, title, inputs = "probe", False, 4, 4

    def __init__(self, name="probe", port=None):
        self.name, self.port = name, port or free_port()
        self.state = os.path.join(WORK, name + ".state")
        os.makedirs(self.state, mode=0o700, exist_ok=True)
        self.start()

    def start(self):
        self.log = open(os.path.join(WORK, self.name + ".err"), "ab")
        self.child = subprocess.Popen(
            [os.path.join(BIN, "freemix-web-probe"), "--port", str(self.port), "--state-dir", self.state, *MORE],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log)
        line = self.child.stdout.readline()
        if not line:
            raise Failed("the probe did not start: %s" % open(self.log.name).read()[-800:])
        self.hello = json.loads(line)
        self.url = self.hello["url"]

    def send(self, order):
        self.child.stdin.write((order + "\n").encode())
        self.child.stdin.flush()

    def answer(self):
        line = self.child.stdout.readline()
        if not line:
            raise Failed("the probe ended")
        return json.loads(line)

    def ask(self, order):
        self.send(order)
        got = self.answer()
        if not got["ok"]:
            raise Failed("the probe refused %r" % order)
        return got

    def enter(self, page, url, role):
        page.sign_in(url, self.hello[role])

    def kill(self):
        self.child.kill()
        self.child.wait()
        self.child.stdin.close()
        self.child.stdout.close()

    def stop(self):
        if self.child.poll() is None:
            try:
                self.send("exit")
                self.child.wait(10)
            except Exception:
                self.child.kill()
                self.child.wait()


class Socket:
    """A minimal WebSocket client."""

    def __init__(self, url):
        host, port, path = re.match(r"ws://([^:/]+):(\d+)(/.*)", url).groups()
        self.s = socket.create_connection((host, int(port)))
        key = base64.b64encode(os.urandom(16)).decode()
        self.s.sendall(("GET %s HTTP/1.1\r\nHost: %s:%s\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\n\r\n" % (path, host, port, key)).encode())
        self.f = self.s.makefile("rb")
        if b" 101 " not in self.f.readline():
            raise Failed("Chromium refused the DevTools connection")
        while self.f.readline() not in (b"\r\n", b""):
            pass
        self.lock = threading.Lock()

    def send(self, text):
        data = text.encode()
        mask = os.urandom(4)
        n = len(data)
        head = bytes([0x81]) + (bytes([0x80 | n]) if n < 126 else bytes([0xFE]) + struct.pack(">H", n) if n < 65536
                                else bytes([0xFF]) + struct.pack(">Q", n))
        body = (int.from_bytes(data, "big") ^ int.from_bytes((mask * (n // 4 + 1))[:n], "big")).to_bytes(n, "big") if n else b""
        with self.lock:
            self.s.sendall(head + mask + body)

    def receive(self):
        out = b""
        while True:
            head = self.f.read(2)
            if len(head) < 2:
                return None
            n = head[1] & 0x7F
            if n == 126:
                n = struct.unpack(">H", self.f.read(2))[0]
            elif n == 127:
                n = struct.unpack(">Q", self.f.read(8))[0]
            data = self.f.read(n)
            if head[0] & 0x0F == 8:
                return None
            if head[0] & 0x0F in (0, 1):
                out += data
                if head[0] & 0x80:
                    return out.decode()


class Browser:
    def __init__(self, name="chromium", trust=None, relay=None):
        self.profile = os.path.join(WORK, name + ".profile")
        shutil.rmtree(self.profile, ignore_errors=True)
        home = os.path.join(WORK, name + ".home")
        shutil.rmtree(home, ignore_errors=True)
        store = os.path.join(home, ".pki", "nssdb")
        os.makedirs(store)
        if trust:
            # As if the operator had installed it: a trusted root for web sites, in this home only.
            for step in (["-N", "--empty-password"], ["-A", "-t", "C,,", "-n", "FreeMix", "-i", trust]):
                subprocess.run(["certutil", "-d", "sql:" + store] + step, check=True, capture_output=True)
        env = dict(os.environ, HOME=home)
        start = ["chromium"]
        if trust and os.path.realpath(shutil.which("chromium") or "") == "/usr/bin/snap":
            # Snap gives its programs the account's own home, where this root must not go. So HOME is set inside the snap.
            start = ["snap", "run", "--shell", "chromium", "-c", 'HOME=$1; export HOME; shift; exec "$SNAP/bin/chromium.launcher" "$@"', "sh", home]
        self.child = subprocess.Popen(
            start + ["--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--disable-extensions",
             "--disable-background-networking", "--disable-component-update", "--disable-sync", "--disable-dev-shm-usage",
             "--host-resolver-rules=" + ("MAP 127.0.0.1:%d %s:%d, MAP * ~NOTFOUND" % (relay.port, relay.address, relay.port) if relay
                                         else "MAP mixer.local 127.0.0.1, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1"),
             "--user-data-dir=" + self.profile, "--remote-debugging-port=0", "about:blank"],
            env=env, stdout=subprocess.DEVNULL, stderr=open(os.path.join(WORK, name + ".log"), "ab"), start_new_session=True)
        ports = os.path.join(self.profile, "DevToolsActivePort")
        wait("Chromium starts", 40, lambda: os.path.exists(ports) and open(ports).read().count("\n") >= 1)
        port = open(ports).read().split()[0]
        info = json.load(urllib.request.urlopen("http://127.0.0.1:%s/json/version" % port))
        self.version = info["Browser"]
        self.ws = Socket(info["webSocketDebuggerUrl"])
        self.next, self.waiting, self.pages, self.lock = 0, {}, {}, threading.Lock()
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        while True:
            try:
                text = self.ws.receive()
            except (OSError, ValueError):
                text = None
            if text is None:
                for box in list(self.waiting.values()):
                    box.put({"error": {"message": "Chromium closed the connection"}})
                return
            m = json.loads(text)
            if "id" in m:
                box = self.waiting.pop(m["id"], None)
                if box:
                    box.put(m)
            elif m.get("sessionId") in self.pages:
                self.pages[m["sessionId"]].event(m["method"], m["params"])

    def call(self, method, params=None, session=None, timeout=30):
        box = queue.Queue()
        with self.lock:
            self.next += 1
            n = self.next
            self.waiting[n] = box
        m = {"id": n, "method": method, "params": params or {}}
        if session:
            m["sessionId"] = session
        self.ws.send(json.dumps(m))
        try:
            got = box.get(timeout=timeout)
        except queue.Empty:
            raise Failed("Chromium did not answer %s" % method)
        if "error" in got:
            raise Failed("%s: %s" % (method, got["error"]["message"]))
        return got["result"]

    def context(self):
        """Its own cookies, like another phone."""
        return self.call("Target.createBrowserContext")["browserContextId"]

    def page(self, context, width=390, height=844, phone=True):
        return Page(self, context, width, height, phone)

    def sleep(self, on):
        """Stops or wakes every page process, as a phone does with a locked screen."""
        for pid in subprocess.run(["pgrep", "-g", str(self.child.pid), "-f", "type=renderer"], capture_output=True, text=True).stdout.split():
            os.kill(int(pid), signal.SIGSTOP if on else signal.SIGCONT)

    def close(self):
        try:
            os.killpg(self.child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        self.child.wait()
        shutil.rmtree(self.profile, ignore_errors=True)


# Runs before the page's own scripts. It only watches.
WATCH = r"""
(()=>{
  const now=()=>Math.round((performance.timeOrigin+performance.now())*1000);
  const tell=o=>{try{__fm(JSON.stringify(Object.assign({at:now()},o)))}catch(e){}};
  document.addEventListener('securitypolicyviolation',e=>tell({csp:e.violatedDirective+' '+e.blockedURI}));
  if(navigator.wakeLock){
    const ask=navigator.wakeLock.request.bind(navigator.wakeLock);
    navigator.wakeLock.request=k=>ask(k).then(l=>{tell({wake:'granted'});return l},e=>{tell({wake:e.name+': '+e.message});throw e});
  }
  const look=()=>{const l=document.getElementById('lights');if(!l)return null;
    return [...l.querySelectorAll('.tally')].map(c=>({kind:c.className.replace('tally ',''),word:c.querySelector('b').textContent,name:(c.querySelector('span')||{textContent:''}).textContent}));};
  let last='';
  const see=()=>{const c=look();const s=JSON.stringify(c);if(s!==last){last=s;tell({cards:c});}};
  new MutationObserver(see).observe(document,{subtree:true,childList:true,attributes:true,characterData:true});
})();
"""


class Page:
    def __init__(self, browser, context, width, height, phone):
        self.b = browser
        self.target = browser.call("Target.createTarget", {"url": "about:blank", "browserContextId": context})["targetId"]
        self.session = browser.call("Target.attachToTarget", {"targetId": self.target, "flatten": True})["sessionId"]
        self.wakes, self.seen, self.logs, self.requests, self.responses, self.crash = [], [], [], [], {}, None
        browser.pages[self.session] = self
        for domain in ("Page", "Runtime", "Log", "Network"):
            self.call(domain + ".enable")
        self.call("Runtime.addBinding", {"name": "__fm"})
        self.call("Page.addScriptToEvaluateOnNewDocument", {"source": WATCH})
        self.resize(width, height, phone)
        self.call("Emulation.setFocusEmulationEnabled", {"enabled": True})
        if phone:
            self.call("Emulation.setTouchEmulationEnabled", {"enabled": True})

    def call(self, method, params=None, timeout=30):
        return self.b.call(method, params, self.session, timeout)

    def resize(self, width, height, phone=True):
        self.call("Emulation.setDeviceMetricsOverride",
                  {"width": width, "height": height, "deviceScaleFactor": 3 if phone else 1, "mobile": phone})

    def event(self, method, p):
        if method == "Runtime.bindingCalled":
            note = json.loads(p["payload"])
            (self.wakes if "wake" in note else self.seen).append(note)
        elif method == "Runtime.exceptionThrown":
            d = p["exceptionDetails"]
            self.logs.append(("script", d.get("exception", {}).get("description") or d["text"]))
        elif method == "Runtime.consoleAPICalled" and p["type"] in ("error", "warning", "assert"):
            self.logs.append(("console", str([a.get("value") for a in p["args"]])))
        elif method == "Log.entryAdded" and p["entry"]["level"] in ("error", "warning"):
            e = p["entry"]
            self.logs.append((e["source"], e["text"] + " " + e.get("url", "")))
        elif method == "Network.requestWillBeSent":
            self.requests.append((time.monotonic(), p["request"]["method"], p["request"]["url"]))
        elif method == "Network.responseReceived":
            self.responses[p["response"]["url"]] = p["response"]

    def run(self, code):
        got = self.call("Runtime.evaluate", {"expression": code, "returnByValue": True, "awaitPromise": True})
        if "exceptionDetails" in got:
            raise Failed("page script: %s" % json.dumps(got["exceptionDetails"])[:600])
        return got["result"].get("value")

    def safe(self, code):
        """None while the page is being replaced."""
        try:
            return self.run(code)
        except Failed:
            return None

    def open(self, url):
        self.call("Page.navigate", {"url": url})
        wait("the page loads", 20, lambda: self.safe("document.readyState==='complete'&&location.href!=='about:blank'"))

    def signed_in(self):
        wait("signed in", 10, lambda: self.safe("document.readyState==='complete'&&!!document.querySelector(\"form[action^='/logout']\")"))

    def sign_in(self, url, token):
        self.open(url)
        self.run("document.querySelector(\"input[name=token]\").value=%s" % json.dumps(token))
        self.press("form:not(#pair) button")
        self.signed_in()

    def sign_in_wrong(self, url):
        self.open(url)
        self.run("document.querySelector(\"input[name=token]\").value='wrong'")
        self.press("form:not(#pair) button")
        wait("the refusal", 10, lambda: self.safe("document.readyState==='complete'&&!!document.querySelector('[role=alert] h1')"))

    def spot(self, css):
        return self.run("(()=>{const e=document.querySelector(%s);e.scrollIntoView({block:'center'});const r=e.getBoundingClientRect();"
                        "return [r.left+r.width/2,r.top+r.height/2]})()" % json.dumps(css))

    def press(self, css):
        """A trusted click: the page cannot tell it from a hand."""
        x, y = self.spot(css)
        for kind in ("mousePressed", "mouseReleased"):
            self.call("Input.dispatchMouseEvent", {"type": kind, "x": x, "y": y, "button": "left", "clickCount": 1})

    def type(self, text, gap=0.0):
        for c in text:
            self.call("Input.dispatchKeyEvent", {"type": "keyDown", "text": c, "key": c, "unmodifiedText": c})
            self.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": c})
            if gap:
                time.sleep(gap)

    def key(self, name):
        """Tab or Enter, by hand."""
        code, text = {"Tab": (9, None), "Enter": (13, "\r")}[name]
        more = {"key": name, "code": name, "windowsVirtualKeyCode": code}
        self.call("Input.dispatchKeyEvent", dict(more, type="keyDown" if text else "rawKeyDown", **({"text": text} if text else {})))
        self.call("Input.dispatchKeyEvent", dict(more, type="keyUp"))

    def picture(self, path):
        with open(path, "wb") as f:
            f.write(base64.b64decode(self.call("Page.captureScreenshot", {"format": "jpeg", "quality": 40})["data"]))

    def close(self):
        self.b.call("Target.closeTarget", {"targetId": self.target})

    def clean(self, name, faults=False):
        """No script error, no policy violation, nothing on the console, and no
        request beyond this machine. Chromium itself logs each failed or refused
        load, so those lines are allowed where the script caused the fault."""
        bad = [m for m in self.logs if not (faults and m[0] == "network")]
        bad += [("csp", s["csp"]) for s in self.seen if "csp" in s]
        check(name + ": no console errors or policy violations", not bad, "; ".join("%s: %s" % m for m in bad[:5]) if bad else "")
        away = [u for _, _, u in self.requests if not re.match(r"http://127\.0\.0\.1:\d+/|https://mixer\.local:\d+/|about:|data:", u)]
        check(name + ": every request goes to this server", not away and self.requests, away[:3] if away else "%d requests" % len(self.requests))


def story(run):
    """Runs one script's story and prints its verdict."""
    held = []
    try:
        made = None
        if os.environ.get("FM_WEB_SERVER") == "daemon-tls":
            made = server()
            held.append(made.stop)
            MADE.append(made)
        kind = os.environ.get("FM_WEB_BROWSER", "chromium")
        if kind == "firefox":
            import web_bidi
            make = web_bidi.Firefox
        elif kind == "webkit":
            import web_webkit
            make = web_webkit.Shelf
        else:
            make = Browser
        more = {}
        if os.environ.get("FM_WEB_RELAY") == "1":
            import web_relay
            made = server()
            held.append(made.stop)
            MADE.append(made)
            made.relay = web_relay.Relay(made.port)
            held.append(made.relay.stop)
            more["relay"] = made.relay
        browser = make(trust=made.ca if made and made.tls else None, **more)
        held.append(browser.close)
        print("browser %s" % browser.version, flush=True)
        line = run(browser, held)
        if UNJUDGED:
            print("NO VERDICT: %s" % "; ".join(UNJUDGED), flush=True)
            code = 75
        else:
            print("PASS %s: %d checks, %s, %s" % (os.path.basename(sys.argv[0])[:-3], CHECKS[0], browser.version, line), flush=True)
            code = 0
    except Failed as why:
        print("FAIL %s" % why, flush=True)
        code = 1
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    sys.exit(code)
