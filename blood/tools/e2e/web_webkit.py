"""WebKitGTK's MiniBrowser for the web stories, over classic WebDriver. It is WebKit, not Safari and not iOS.

WebDriver has no events, so the page keeps its own log, and one session is one browser with its own cookies.
"""
import glob, http.client, json, os, signal, subprocess, sys, time
from web_cdp import WATCH, WORK, Failed, Page, check, free_port, server, wait

MINI = (glob.glob("/usr/lib/*/webkit2gtk-4.1/MiniBrowser") or ["MiniBrowser"])[0]


def trust(root, name):
    """GnuTLS reads the system's bundle and glibc its hosts file; both are replaced for this mount namespace only."""
    for path, more in (("/etc/ssl/certs/ca-certificates.crt", open(root).read()), ("/etc/hosts", "\n127.0.0.1 %s\n" % name)):
        mine = os.path.join(WORK, os.path.basename(path))
        with open(mine, "w") as f:
            f.write(open(path).read() + more)
        os.chmod(mine, 0o644)
        subprocess.run(["mount", "--bind", mine, path], check=True)


class WebKit(Page):
    """One browser with one page."""

    def __init__(self, width=390, height=844):
        self.port, self.id = free_port(), None
        self.log = open(os.path.join(WORK, "webkit.log"), "ab")
        self.child = subprocess.Popen(["WebKitWebDriver", "--port=%d" % self.port], stdout=self.log, stderr=self.log, start_new_session=True)
        wait("WebKitWebDriver starts", 20, lambda: self.up())
        made = self.ask("POST", "/session", {"capabilities": {"alwaysMatch": {"webkitgtk:browserOptions": {"binary": MINI, "args": ["--automation"]}}}}, 60)
        self.id, self.version = made["sessionId"], "WebKitGTK %s" % made["capabilities"]["browserVersion"]
        self.resize(width, height)

    def up(self):
        try:
            return self.ask("GET", "/status") is not None
        except OSError:
            return False

    def ask(self, method, path, body=None, timeout=40):
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=timeout)
        try:
            link.request(method, path if self.id is None else "/session/" + self.id + path, None if body is None else json.dumps(body),
                         {"Content-Type": "application/json"})
            value = json.loads(link.getresponse().read())["value"]
        finally:
            link.close()
        if isinstance(value, dict) and "error" in value:
            raise Failed("%s: %s" % (value["error"], value.get("message", "")[:300]))
        return value

    def resize(self, width, height, phone=True):
        self.ask("POST", "/window/rect", {"width": width, "height": height})

    def run(self, code):
        got = self.ask("POST", "/execute/async", {"args": [], "script":
                       "const done=arguments[0];(async()=>(%s\n))().then(v=>done({v}),e=>done({e:String(e)}))" % code.strip().rstrip(";")})
        if "e" in got:
            raise Failed("page script: %s" % got["e"])
        return got.get("v")

    def open(self, url):
        self.ask("POST", "/url", {"url": url})
        wait("the page loads", 20, lambda: self.safe("document.readyState==='complete'"))
        self.watch()

    def watch(self):
        self.run("(()=>{if(!window.__log){window.__log=[];window.__fm=t=>window.__log.push(JSON.parse(t));%s\naddEventListener('error',e=>__fm(JSON.stringify({fault:e.message})));}})()" % WATCH.strip().rstrip(";"))

    @property
    def seen(self):
        return self.safe("window.__log") or []

    def take_keyboard(self):
        """Every page is a window here, and the one opened last has the keyboard: no window manager gives it back."""
        found = subprocess.run(["xdotool", "search", "--onlyvisible", "--class", "MiniBrowser"], capture_output=True, text=True).stdout.split()
        for one in found:
            subprocess.run(["xdotool", "windowfocus", one], capture_output=True)
            for _ in range(20):
                if self.run("document.hasFocus()"):
                    return
                time.sleep(0.02)
        raise Failed("none of %d windows gives the page the keyboard" % len(found))

    def press(self, css):
        x, y = self.spot(css)
        self.ask("POST", "/actions", {"actions": [{"type": "pointer", "id": "p", "parameters": {"pointerType": "mouse"}, "actions": [
            {"type": "pointerMove", "x": int(x), "y": int(y)}, {"type": "pointerDown", "button": 0}, {"type": "pointerUp", "button": 0}]}]})

    def type(self, text, gap=0.0):
        for c in text:
            self.ask("POST", "/actions", {"actions": [{"type": "key", "id": "k", "actions": [{"type": "keyDown", "value": c}, {"type": "keyUp", "value": c}]}]})

    KEYS = {"Tab": "\ue004", "Enter": "\ue007"}

    def key(self, name):
        self.type(self.KEYS[name])

    def clean(self, name, faults=False):
        """What the page itself can tell since it opened. The driver has no console, so messages there go unseen."""
        bad = [m.get("csp") or m["fault"] for m in self.seen if "csp" in m or "fault" in m]
        check(name + ": no script error or policy violation since the page opened (console not readable here)", not bad, "; ".join(bad[:5]))
        away = self.run("performance.getEntriesByType('resource').map(r=>r.name).filter(u=>!u.startsWith(location.origin+'/')&&!u.startsWith('data:'))")
        check(name + ": every request goes to this server", not away, away[:3] if away else "")

    def cookies(self):
        return self.ask("GET", "/cookie")

    def close(self):
        try:
            self.ask("DELETE", "", timeout=10)
        except (OSError, Failed):
            pass
        try:
            os.killpg(self.child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        self.child.wait()


class Shelf:
    """The interface of the other browsers: here every page is a browser of its own."""

    def __init__(self, trust=None):
        self.open, self.version = [], "WebKitGTK"
        if trust:
            if os.environ.get("FM_WEB_OWN_MOUNTS") != "1":
                raise Failed("trust the root in a mount namespace, as web_webkit.sh does")
            from web_daemon import NAME
            globals()["trust"](trust, NAME)

    def context(self):
        return None

    def page(self, context, width=390, height=844, phone=True):
        self.open.append(WebKit(width, height))
        self.version = self.open[-1].version
        return self.open[-1]

    def close(self):
        for one in self.open:
            one.close()
