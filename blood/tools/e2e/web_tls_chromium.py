"""The daemon's own certificate in a real Chromium: the first visit without trust, and what trust changes."""
import hashlib, json, os, re, ssl, time, urllib.parse, urllib.request
from web_cdp import Browser, Failed, check, server, story, wait
from web_daemon import NAME


def interstitial(page, url):
    page.call("Page.navigate", {"url": url})
    wait("the warning", 15, lambda: page.safe("document.readyState==='complete'&&!!document.getElementById('error-code')"))
    return page.run("({title:document.querySelector('h1').innerText,code:document.getElementById('error-code').innerText,"
                    "go:!!document.getElementById('proceed-link'),text:document.body.innerText})")


class Phone:
    """A tally page without a browser, at an address of its own: one connection for its stream, one for the rest."""

    def __init__(self, daemon, n):
        self.d, self.jar, self.viewer = daemon, {}, 0
        source = ("127.0.1.%d" % n, 0)
        self.link = daemon.connect(source)
        page = self.ask("GET", "/tally/1?lang=en")[1]
        form = {"csrf": self.key(page), "page": "/tally", "live": "1", "follow": "1", "token": daemon.keys["viewer"]}
        if self.ask("POST", "/login?lang=en", form)[0] != 303:
            raise Failed("phone %d could not sign in" % n)
        self.csrf = self.key(self.ask("GET", "/tally/1?lang=en")[1])
        self.stream = daemon.connect(source)
        self.stream.request("GET", "/tally/events?input=1", headers=self.heads())
        self.events = self.stream.getresponse()
        if self.events.status != 200:
            raise Failed("phone %d got %d for its stream" % (n, self.events.status))

    def key(self, page):
        return re.search(r"name=.csrf. value=.([0-9a-f]+)", page).group(1)

    def heads(self):
        return {"Cookie": "; ".join("%s=%s" % c for c in self.jar.items()), "Origin": "https://127.0.0.1:%d" % self.d.port,
                "Content-Type": "application/x-www-form-urlencoded"}

    def ask(self, method, path, form=None):
        self.link.request(method, path, urllib.parse.urlencode(form) if form else None, self.heads())
        got = self.link.getresponse()
        for name, value in got.getheaders():
            if name.lower() == "set-cookie":
                key, _, rest = value.partition("=")
                self.jar[key] = rest.split(";")[0]
        return got.status, got.read().decode()

    def light(self, want):
        """Reads and confirms frames until the light is `want`."""
        end = time.monotonic() + 8
        while time.monotonic() < end:
            line = self.events.readline().decode()
            if not line.startswith("data:"):
                continue
            m = json.loads(line[5:])
            self.viewer = m.get("viewer") or self.viewer
            if m.get("n") and self.ask("POST", "/tally/seen", {"csrf": self.csrf, "viewer": self.viewer, "n": m["n"]})[0] != 204:
                raise Failed("a confirmation was refused")
            if m.get("inputs") and m["inputs"][0]["light"] == want:
                return
        raise Failed("a phone never saw %s" % want)


def run(browser, held):
    probe = server()
    by_address = "https://127.0.0.1:%d" % probe.port

    print("the first visit, without the certificate")
    stranger = Browser("stranger")
    held.append(stranger.close)
    alike = [w.replace("/stranger.", "/chromium.") for w in stranger.child.args]
    check("it is started like the one that has the certificate, and neither is told to ignore errors",
          alike == browser.child.args and not any("ignore-cert" in w or "insecure" in w for w in alike), " ".join(alike)[:200])
    page = stranger.page(stranger.context())
    seen = interstitial(page, probe.url + "/")
    check("Chromium warns before it sends anything", seen["code"] in ("net::ERR_CERT_AUTHORITY_INVALID", "NET::ERR_CERT_AUTHORITY_INVALID"), "%s: %s" % (seen["title"], seen["code"]))
    check("a visitor may still go on by hand", seen["go"], "no HSTS is remembered from an untrusted visit")
    page.run("document.getElementById('details-button').click()")
    page.run("document.getElementById('proceed-link').click()")
    wait("the start page", 10, lambda: page.safe("!!document.querySelector(\"a[href='/freemix-ca.crt']\")"))
    check("the start page offers the certificate and says how to install it", "SHA-256" in page.run("document.body.innerText"))
    der = page.run("(async()=>{const r=await fetch('/freemix-ca.crt').catch(()=>null);return r?r.status:'blocked'})()")
    print("  info a script may not fetch it from this page (%s): it is a link to follow" % der)
    context = ssl.create_default_context(cafile=probe.ca)
    with urllib.request.urlopen(urllib.request.Request(by_address + "/freemix-ca.crt"), context=context) as answer:
        body = answer.read()
        kind = answer.headers["Content-Type"]
    mine = ssl.PEM_cert_to_DER_cert(open(probe.ca).read())
    print_ = ":".join("%02X" % b for b in hashlib.sha256(mine).digest())
    check("the download is that very root", body == mine and kind == "application/x-x509-ca-cert", kind)
    check("the daemon prints the fingerprint to compare", "ca_fingerprint=" + print_ in open(probe.log.name).read())
    page.close()

    print("with the certificate installed")
    page = browser.page(browser.context())
    page.open(probe.url + "/")
    check("no warning, and a secure context", page.run("isSecureContext&&location.protocol==='https:'"))
    head = {k.lower(): v for k, v in [r for u, r in page.responses.items() if u == probe.url + "/"][0]["headers"].items()}
    check("HSTS is one week, for this name only", head.get("strict-transport-security") == "max-age=604800", head.get("strict-transport-security"))
    details = [r for u, r in page.responses.items() if u == probe.url + "/"][0]["securityDetails"]
    check("a modern connection", details["protocol"] == "TLS 1.3" and NAME in details["sanList"], "%s, %s" % (details["protocol"], details["cipher"]))
    page.open(probe.url + "/tally/1?lang=en#pair=" + probe.ask("pair viewer")["code"])
    page.signed_in()
    wait("the light", 5, lambda: page.run("!!document.querySelector('.tally.program')"))
    check("pairing and the light work over HTTPS", True)
    cookies = {c["name"]: c for c in page.call("Network.getCookies", {"urls": [probe.url + "/"]})["cookies"]}
    good = sorted(cookies) == ["__Host-freemix", "__Host-freemix-device"] and all(
        c["secure"] and c["httpOnly"] and c.get("sameSite") == "Strict" and c["path"] == "/" and c["domain"] == NAME for c in cookies.values())
    check("cookies are Secure, HttpOnly, SameSite=Strict and for this host only", good,
          ", ".join("%s %s days" % (n, round((c["expires"] - time.time()) / 86400, 1)) for n, c in sorted(cookies.items())))
    check("scripts cannot read them", page.run("document.cookie") == "")
    check("the screen lock request is granted", page.wakes and page.wakes[0]["wake"] == "granted", page.wakes[:1])
    icon = page.run("(async()=>{const r=await fetch('/favicon.ico');return [r.status,r.headers.get('content-type')]})()")
    check("the icon is served", icon == [200, "image/svg+xml"], icon)
    page.call("Page.navigate", {"url": probe.url.replace("https:", "http:") + "/tally/1"})
    wait("the upgrade", 10, lambda: page.safe("location.protocol==='https:'&&!!document.getElementById('tally')"))
    check("a typed http:// address is upgraded by the browser itself", True)
    typed = [u for _, _, u in page.requests if u.startswith("http:")]
    check("that address was the only plain request", len(typed) == 1, "the browser answered it itself, nothing went out")
    page.requests = [r for r in page.requests if r[2] not in typed]
    page.clean("trusted name")

    other = browser.page(browser.context())
    other.open(by_address + "/")
    head = {k.lower(): v for k, v in [r for u, r in other.responses.items() if u == by_address + "/"][0]["headers"].items()}
    check("the certificate also covers the address, without HSTS there", "strict-transport-security" not in head)
    other.close()
    page.close()

    print("a full house")
    probe.ask("cut 2")
    crowd = [Phone(probe, n + 1) for n in range(32)]
    probe.ask("cut 1")
    for one in crowd:
        one.light("program")
    check("32 phones at 32 addresses follow a cut over HTTPS at once", True, "64 connections")
    return "warning, installation, cookies, HSTS, upgrade and 32 phones"


story(run)
