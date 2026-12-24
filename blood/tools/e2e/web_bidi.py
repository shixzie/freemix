"""Firefox for the web_*.py stories, over WebDriver BiDi, with the interface of web_cdp's Browser and Page."""
import base64, json, os, queue, re, shutil, signal, subprocess, threading, time
from web_cdp import WATCH, WORK, Failed, Page, Socket, check, free_port, wait


def told(value):
    """A BiDi remote value as plain data."""
    kind = value.get("type")
    if kind in ("undefined", "null"):
        return None
    if kind in ("string", "number", "boolean"):
        return value["value"]
    if kind == "array":
        return [told(v) for v in value.get("value", [])]
    if kind == "object":
        return {k: told(v) for k, v in value.get("value", [])}
    return kind


class Firefox:
    def __init__(self, name="firefox", trust=None, prefs={}):
        self.profile = os.path.join(WORK, name + ".profile")
        shutil.rmtree(self.profile, ignore_errors=True)
        os.makedirs(self.profile)
        self.prefs = {
            "browser.shell.checkDefaultBrowser": False, "datareporting.policy.dataSubmissionEnabled": False, "app.update.enabled": False,
            "toolkit.telemetry.enabled": False, "network.captive-portal-service.enabled": False, "network.connectivity-service.enabled": False,
            "browser.safebrowsing.malware.enabled": False, "browser.safebrowsing.phishing.enabled": False, "extensions.systemAddon.update.enabled": False,
            "browser.aboutwelcome.enabled": False, "datareporting.healthreport.uploadEnabled": False, "extensions.getAddons.cache.enabled": False,
            "services.settings.server": "data:,", "browser.region.network.url": "", "network.dns.localDomains": "mixer.local",
            "remote.active-protocols": 1, "browser.newtabpage.enabled": False, "general.smoothScroll": False, "browser.startup.homepage": "about:blank",
        }
        with open(os.path.join(self.profile, "user.js"), "w") as f:
            for k, v in dict(self.prefs, **prefs).items():
                f.write("user_pref(%s, %s);\n" % (json.dumps(k), json.dumps(v)))
        if trust:
            for step in (["-N", "--empty-password"], ["-A", "-t", "C,,", "-n", "FreeMix", "-i", trust]):
                subprocess.run(["certutil", "-d", "sql:" + self.profile] + step, check=True, capture_output=True)
        port = free_port()
        self.child = subprocess.Popen(["firefox-esr", "--headless", "--no-remote", "--profile", self.profile, "--remote-debugging-port", str(port)],
                                      env=dict(os.environ, HOME=self.profile, MOZ_CRASHREPORTER_DISABLE="1"), stdout=subprocess.DEVNULL,
                                      stderr=open(os.path.join(WORK, name + ".log"), "ab"), start_new_session=True)

        def join():
            try:
                return Socket("ws://127.0.0.1:%d/session" % port)
            except (OSError, Failed):
                return None
        self.ws = wait("Firefox starts", 60, join, 0.2)[0]
        self.next, self.waiting, self.pages, self.lock = 0, {}, {}, threading.Lock()
        threading.Thread(target=self.listen, daemon=True).start()
        made = self.call("session.new", {"capabilities": {}})["capabilities"]
        self.version = "%s/%s" % (made["browserName"].capitalize(), made["browserVersion"])
        self.call("session.subscribe", {"events": ["log.entryAdded", "network.beforeRequestSent", "network.responseStarted", "script.message"]})
        self.call("script.addPreloadScript", {"functionDeclaration": "(send)=>{window.__fm=t=>send(t);%s}" % WATCH,
                                              "arguments": [{"type": "channel", "value": {"channel": "fm"}}]})

    listen = None

    def context(self):
        return self.call("browser.createUserContext")["userContext"]

    def page(self, context, width=390, height=844, phone=True):
        return FirefoxPage(self, context, width, height, phone)

    def call(self, method, params=None, timeout=30):
        box = queue.Queue()
        with self.lock:
            self.next += 1
            n = self.next
            self.waiting[n] = box
        self.ws.send(json.dumps({"id": n, "method": method, "params": params or {}}))
        try:
            got = box.get(timeout=timeout)
        except queue.Empty:
            raise Failed("Firefox did not answer %s" % method)
        if got.get("type") == "error" or "error" in got:
            raise Failed("%s: %s" % (method, got.get("message") or got.get("error")))
        return got["result"]

    def close(self):
        try:
            os.killpg(self.child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        self.child.wait()
        shutil.rmtree(self.profile, ignore_errors=True)


def listen(self):
    while True:
        try:
            text = self.ws.receive()
        except (OSError, ValueError):
            text = None
        if text is None:
            for box in list(self.waiting.values()):
                box.put({"error": "Firefox closed the connection"})
            return
        m = json.loads(text)
        if m.get("id") is not None:
            box = self.waiting.pop(m["id"], None)
            if box:
                box.put(m)
            continue
        p = m.get("params", {})
        where = p.get("context") or p.get("source", {}).get("context")
        if where in self.pages:
            self.pages[where].event(m["method"], p)


Firefox.listen = listen


class FirefoxPage(Page):
    """Only what differs from Chromium."""

    def __init__(self, browser, context, width, height, phone):
        self.b, self.phone = browser, phone
        self.id = browser.call("browsingContext.create", {"type": getattr(browser, "pages_as", "tab"), "userContext": context})["context"]
        self.wakes, self.seen, self.logs, self.requests, self.responses = [], [], [], [], {}
        browser.pages[self.id] = self
        browser.front = self.id
        self.resize(width, height)

    def resize(self, width, height, phone=True):
        self.b.call("browsingContext.setViewport", {"context": self.id, "viewport": {"width": width, "height": height}, "devicePixelRatio": 3 if self.phone else 1})

    def event(self, method, p):
        if method == "script.message":
            note = json.loads(p["data"]["value"])
            (self.wakes if "wake" in note else self.seen).append(note)
        elif method == "log.entryAdded" and p["level"] in ("error", "warn"):
            text = p.get("text") or ""
            # Chromium files these under the network.
            broken = re.match(r"Firefox can.t establish a connection|The connection to .* was interrupted", text)
            self.logs.append(("network" if broken else p["type"], text))
        elif method == "network.beforeRequestSent":
            self.requests.append((time.monotonic(), p["request"]["method"], p["request"]["url"]))
        elif method == "network.responseStarted":
            r = p["response"]
            self.responses[r["url"]] = {"url": r["url"], "status": r["status"], "mimeType": r["mimeType"].split(";")[0],
                                        "headers": {h["name"]: h["value"].get("value", "") for h in r["headers"]}}

    def run(self, code):
        got = self.b.call("script.evaluate", {"expression": code, "target": {"context": self.id}, "awaitPromise": True, "userActivation": False,
                                              "serializationOptions": {"maxObjectDepth": 8}})
        if got["type"] == "exception":
            raise Failed("page script: %s" % got["exceptionDetails"]["text"])
        return told(got["result"])

    def open(self, url):
        self.b.call("browsingContext.navigate", {"context": self.id, "url": url, "wait": "complete"})
        wait("the page loads", 20, lambda: self.safe("document.readyState==='complete'&&location.href!=='about:blank'"))

    def act(self, kind, actions, more=None):
        # Keys go to the tab in front, and a tab behind it has slow timers.
        if self.b.front != self.id:
            self.b.call("browsingContext.activate", {"context": self.id})
            self.b.front = self.id
        self.b.call("input.performActions", {"context": self.id, "actions": [dict({"type": kind, "id": kind, "actions": actions}, **(more or {}))]})

    def take_keyboard(self):
        """After Tab has gone on into Firefox's own bar. Neither a click nor `activate` alone brings it back here."""
        other = self.b.call("browsingContext.create", {"type": "tab"})["context"]
        for one in (other, self.id):
            self.b.call("browsingContext.activate", {"context": one})
        self.b.call("browsingContext.close", {"context": other})
        self.b.front = self.id
        wait("the page has the keyboard", 5, lambda: self.run("document.hasFocus()"))

    def press(self, css):
        x, y = self.spot(css)
        self.act("pointer", [{"type": "pointerMove", "x": int(x), "y": int(y)}, {"type": "pointerDown", "button": 0}, {"type": "pointerUp", "button": 0}])

    def type(self, text, gap=0.0):
        for c in text:
            self.act("key", [{"type": "keyDown", "value": c}, {"type": "keyUp", "value": c}])
            if gap:
                time.sleep(gap)

    KEYS = {"Tab": "\ue004", "Enter": "\ue006"}

    def key(self, name):
        self.type(self.KEYS[name])

    def close(self):
        self.b.call("browsingContext.close", {"context": self.id})
