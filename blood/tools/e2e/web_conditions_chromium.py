"""The tally page under a phone's conditions: other screens and settings, a slow processor and network,
sleep, lost connections, and a server that goes down at the worst moment. The network is web_relay.py."""
import random, statistics, time
from web_cdp import Failed, check, server, story, wait
from web_tally_chromium import BACKOFF, GREEN, LOOK, RED, SILENCE, expect, fits, is_kind, latency

TIMES = {}


class Truth:
    """What was on Program, and since when, to judge every red the page showed."""

    def __init__(self, probe):
        self.probe, self.log = probe, []

    def cut(self, number):
        self.log.append((self.probe.ask("cut %d" % number)["at_us"], number))

    def stale(self, page, since=0):
        """The longest time that a red outlived its cut, in seconds."""
        worst, looks = 0.0, [s for s in page.seen if s.get("cards")]
        for at, number in self.log:
            if number == 1 or at < since:
                continue
            back = [t for t, n in self.log if t > at and n == 1]
            until = back[0] if back else float("inf")
            shown = [s for s in looks if s["at"] <= at]
            if shown and shown[-1]["cards"][0]["kind"] == "program":
                end = next((s["at"] for s in looks if s["at"] > at and s["cards"][0]["kind"] != "program"), min(until, time.time() * 1e6))
                worst = max(worst, (min(end, until) - at) / 1e6)
            for s, after in zip(looks, looks[1:] + [None]):
                # A red that begins while something else is on air.
                if at + 1e6 < s["at"] < until and s["cards"][0]["kind"] == "program":
                    worst = max(worst, ((min(after["at"], until) if after else until) - at) / 1e6)
        return worst


def outage(page, name, begin, end, limit=SILENCE + 1.0, back=BACKOFF + SILENCE):
    """Loses the server and gets it back. Notes both times."""
    expect(page, "program", name + ": red before", 20)
    begin()
    at = time.monotonic()
    wait(name + ": unknown", limit, lambda: is_kind(page, "lost"))
    lost = time.monotonic() - at
    time.sleep(1.0)
    if not is_kind(page, "lost"):
        raise Failed("%s: a color came back while the server was away" % name)
    end()
    at = time.monotonic()
    wait(name + ": light again", back, lambda: is_kind(page, "idle") or is_kind(page, "preview"))
    again = time.monotonic() - at
    TIMES.setdefault(name, []).append((lost, again))
    check(name + ": unknown in time, then the new state by itself", True, "unknown after %.2f s, light %.2f s after the return" % (lost, again))


def run(browser, held):
    probe = server()
    held.append(probe.stop)
    truth = Truth(probe)
    phone = browser.context()
    page = browser.page(phone, 360, 640)
    page.open(probe.url + "/tally/1?lang=en#pair=" + probe.ask("pair viewer")["code"])
    wait("the light", 10, lambda: is_kind(page, "program"))

    print("screens and settings")
    for width, height in ((360, 640), (640, 360)):
        page.resize(width, height)
        time.sleep(0.2)
        fits(page, "%dx%d" % (width, height))
        page.call("Page.setFontSizes", {"fontSizes": {"standard": 32, "fixed": 26}})
        time.sleep(0.2)
        wide = page.run("[document.documentElement.scrollWidth,innerWidth,parseFloat(getComputedStyle(document.documentElement).fontSize)]")
        c = expect(page, "program", "%dx%d with text at 200%%" % (width, height))
        check("no sideways scrolling at 200% text", wide[0] <= wide[1] and wide[2] == 32, "%s, light %s" % (wide, [round(v) for v in c["box"]]))
        page.call("Page.setFontSizes", {"fontSizes": {"standard": 16, "fixed": 13}})
    page.resize(360, 640)
    for name, features in (("reduced motion", [("prefers-reduced-motion", "reduce")]), ("high contrast", [("forced-colors", "active")]),
                           ("light scheme", [("prefers-color-scheme", "light")])):
        page.call("Emulation.setEmulatedMedia", {"features": [{"name": n, "value": v} for n, v in features]})
        expect(page, "program", "red with " + name)
        check(name + ": nothing moves", page.run("document.getAnimations().length") == 0)
    page.call("Emulation.setEmulatedMedia", {"features": []})
    page.call("Emulation.setAutoDarkModeOverride", {"enabled": True})
    expect(page, "program", "red with forced dark mode")
    page.call("Emulation.setAutoDarkModeOverride", {})

    print("a slow processor")
    page.call("Emulation.setCPUThrottlingRate", {"rate": 6})
    probe.ask("cut 2")
    wait("off before the cuts", 3, lambda: not is_kind(page, "program"))
    slow = latency(probe, page, 30)
    check("every cut shows at a sixth of the speed", max(slow) < 500, "median %.1f ms, worst %.1f ms" % (statistics.median(slow), max(slow)))
    page.call("Emulation.setCPUThrottlingRate", {"rate": 1})

    print("asleep and awake")
    for seconds in (1.0, 6.0, 12.0):
        truth.cut(1)
        expect(page, "program", "red before %.0f s of sleep" % seconds)
        page.seen.clear()
        browser.sleep(True)
        time.sleep(0.2)
        truth.cut(2)
        time.sleep(seconds)
        if page.seen:
            raise Failed("the page was not asleep")
        browser.sleep(False)
        at = time.time() * 1e6
        wait("the state after sleep", BACKOFF, lambda: is_kind(page, "idle") or is_kind(page, "preview"))
        first = next(s for s in page.seen if s.get("cards"))
        late = [s for s in page.seen if s.get("cards") and s["cards"][0]["kind"] == "program"]
        check("after %.0f s of sleep the old red goes at once" % seconds, not late and first["at"] - at < 5e5,
              "%r after %.0f ms, the new state after %.0f ms" % (first["cards"][0]["word"], (first["at"] - at) / 1000,
              (next(s["at"] for s in page.seen if s.get("cards") and s["cards"][0]["kind"] in ("idle", "preview")) - at) / 1000))
    truth.cut(1)
    expect(page, "program", "red before the tab is hidden")
    page.call("Emulation.setFocusEmulationEnabled", {"enabled": False})
    front = browser.page(phone, 360, 640)
    browser.call("Target.activateTarget", {"targetId": front.target})
    hidden = page.run("document.visibilityState")
    page.seen.clear()
    truth.cut(2)
    wait("a hidden tab goes on", 3, lambda: is_kind(page, "idle") or is_kind(page, "preview"))
    time.sleep(12)
    truth.cut(1)
    truth.cut(2)
    time.sleep(1)
    browser.call("Target.activateTarget", {"targetId": page.target})
    front.close()
    check("a tab in the background is not red when it returns", not is_kind(page, "program") and (is_kind(page, "idle") or is_kind(page, "preview")),
          "it was %s, then %s" % (hidden, page.run("document.visibilityState")))
    page.call("Emulation.setFocusEmulationEnabled", {"enabled": True})

    print("connections lost")
    def offline(on):
        page.call("Network.emulateNetworkConditions", {"offline": on, "latency": 0, "downloadThroughput": -1, "uploadThroughput": -1})
    for _ in range(3):
        truth.cut(1)
        outage(page, "flight mode", lambda: offline(True), lambda: (truth.cut(2), offline(False)))
    for _ in range(2):
        truth.cut(1)
        outage(page, "stalled server", lambda: probe.send("stall 6500"), lambda: (probe.answer(), truth.cut(2)))
    net = probe.relay
    check("the page's traffic goes through the relay", net.count > 0, "%d connections" % net.count)
    for _ in range(3):
        truth.cut(1)
        outage(page, "silent network", lambda: net.rule({"silent": True}), lambda: (net.rule(None), truth.cut(2)))
    for name, rule in (("400 ms round trip and 2% loss", {"delay": 0.2, "loss": 0.02}), ("Slow 3G", {"delay": 1.0, "rate": 50000})):
        net.rule(rule)
        time.sleep(3)
        begin, took = time.time() * 1e6, []
        page.seen.clear()
        for n in range(16):
            on = n % 2 == 0
            first = len(page.seen)
            truth.cut(1 if on else 2)
            at = truth.log[-1][0]
            when, _ = wait("cut %d over %s" % (n, name), 30, lambda: next((s["at"] for s in page.seen[first:] if s.get("cards") and s["at"] >= at
                           and s["cards"][0]["kind"] != "lost" and (s["cards"][0]["kind"] == "program") == on), None))
            took.append((when - at) / 1e6)
        lost = len([s for s in page.seen if s.get("cards") and s["cards"][0]["kind"] == "lost"])
        stale = truth.stale(page, begin)
        check(name + ": every cut arrives and no red outlives the limit", stale <= SILENCE + 1.0,
              "cut to light median %.2f s, worst %.2f s; longest stale red %.2f s; %d times unknown; %d packets lost" % (
                  statistics.median(took), max(took), stale, lost, net.lost))
        start = time.monotonic()
        page.open(probe.url + "/tally/1?lang=en")
        wait("a fresh page over " + name, 60, lambda: is_kind(page, "idle") or is_kind(page, "preview"))
        check(name + ": a page opened there gets its light", True, "%.1f s" % (time.monotonic() - start))
    net.rule(None)

    print("the server goes down as the sign-in ends")
    ends = {}
    for n in range(12):
        probe.ask("cut 2")
        truth.cut(1)
        # Only another address loads anew; the pairing code alone would not.
        page.open(probe.url + "/whoami?lang=en")
        page.open(probe.url + "/tally/1?lang=en#pair=" + probe.ask("pair viewer")["code"])
        expect(page, "program", "round %d: red" % (n + 1), 10)
        page.seen.clear()
        probe.ask("revoke")
        # The stream ends within a second of the revocation, and the page asks for its next self at once.
        if n % 3 == 0:
            wait("the end of the stream", 3, lambda: not is_kind(page, "program"), 0.001)
        else:
            time.sleep(random.uniform(0.7, 1.05))
        probe.kill()
        time.sleep(1.2)
        state = page.run("[location.protocol,!!document.getElementById('tally'),!!document.querySelector('form#pair'),!!document.querySelector('.tally.program')]")
        if not state[0].startswith("http") or state[1] == state[2] or state[3]:
            raise Failed("round %d ended on %s" % (n, state))
        ends["sign-in form" if state[2] else "unknown light"] = ends.get("sign-in form" if state[2] else "unknown light", 0) + 1
        probe.start()
        wait("the sign-in form", BACKOFF + 3, lambda: page.run("!!document.querySelector('form#pair')&&!document.querySelector('.tally')"))
    check("it never ends on the browser's own error page", True, ", ".join("%d times %s" % (v, k) for k, v in ends.items()) + ", then always the form")
    page.clean("phone conditions", faults=True)
    return "; ".join("%s: unknown after %.2f s at worst, back within %.2f s" % (k, max(a for a, _ in v), max(b for _, b in v)) for k, v in TIMES.items())


if __name__ == "__main__":
    story(run)
