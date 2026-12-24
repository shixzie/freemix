"""What a camera operator's phone shows on /tally/<input>, in a real Chromium."""
import os, random, re, statistics, sys, time
from web_cdp import Failed, Page, check, server, story, wait

CUTS = 60
SILENCE = 4.0      # TALLY_PAGE_SILENCE_MS
BACKOFF = 12.5     # TALLY_MAX_BACKOFF_MS with its spread
PAGES = 32         # MAX_TALLY_VIEWERS
CONFIRM = 2.5      # TALLY_CUT_CONFIRM_MS
PER_SIGN_IN = 4    # MAX_TALLY_PAGES
RED, GREEN, OFF = "rgb(196, 0, 29)", "rgb(0, 112, 47)", "rgb(21, 31, 46)"

# Words of the state that are broken over two lines.
BROKEN = """(()=>{const t=document.querySelector('.tally b').firstChild,out=[];for(const m of t.data.matchAll(/\\S+/g)){const r=document.createRange();
r.setStart(t,m.index);r.setEnd(t,m.index+m[0].length);if(r.getClientRects().length!==1)out.push(m[0]);}return out})()"""

LOOK = """(()=>{const root=document.getElementById('tally');if(!root)return null;const c=root.querySelector('.tally');if(!c)return null;
const s=getComputedStyle(c),r=c.getBoundingClientRect(),n=c.querySelector('span');
return {kind:c.className.replace('tally ','').replace(' gone',''),word:c.querySelector('b').textContent,name:n?n.textContent:'',color:s.backgroundColor,image:s.backgroundImage,
 text:getComputedStyle(c.querySelector('b')).color,size:parseFloat(getComputedStyle(c.querySelector('b')).fontSize),box:[r.left,r.top,r.right,r.bottom],view:[innerWidth,innerHeight],wide:document.documentElement.scrollWidth,
 link:root.dataset.link,say:document.getElementById('link').textContent,shown:s.visibility==='visible'&&r.width>0&&r.height>0}})()"""


def is_kind(page, kind):
    c = page.safe(LOOK)
    if not c or c["kind"] != kind or not c["shown"]:
        return None
    if kind == "lost":
        return c if "repeating-linear-gradient" in c["image"] and c["color"] not in (RED, GREEN) else None
    return c if c["color"] == {"program": RED, "preview": GREEN, "idle": OFF}[kind] and c["image"] == "none" else None


def expect(page, kind, name, seconds=2.0):
    try:
        got, took = wait(name, seconds, lambda: is_kind(page, kind))
    except Failed as why:
        raise Failed("%s; it shows %s" % (why, page.safe(LOOK)))
    if kind in ("program", "preview") and got["text"] != "rgb(255, 255, 255)":
        raise Failed("%s: the word is %s on %s" % (name, got["text"], got["color"]))
    if page.run(BROKEN):
        raise Failed("%s: a word is broken over two lines: %s" % (name, page.run(BROKEN)))
    check(name, True, "%s, %r %r" % (kind, got["word"], got["name"]))
    return got


def reds(page, since_us):
    return [s for s in page.seen if s["at"] >= since_us and s.get("cards") and any(c["kind"] == "program" for c in s["cards"])]


def fits(page, name):
    c = page.run(LOOK)
    left, top, right, bottom = c["box"]
    width, height = c["view"]
    seen = max(0, min(bottom, height) - max(top, 0))
    check("%s: the light fills the width and is seen without scrolling" % name,
          c["wide"] <= width and left >= 0 and right <= width and right - left >= width * 0.8 and top < height * 0.15 and seen >= height * 0.55,
          "light %dx%d at y=%d, %d px of it in a %dx%d view, word %d px" % (right - left, bottom - top, top, seen, width, height, c["size"]))


def latency(probe, page, cuts):
    """Milliseconds from the show's cut to the changed light."""
    out = []
    for n in range(cuts):
        on = n % 2 == 0
        first = len(page.seen)
        at = probe.ask("cut %d" % (1 if on else 2))["at_us"]

        def changed():
            for s in page.seen[first:]:
                if s.get("cards") and s["at"] >= at and (s["cards"][0]["kind"] == "program") == on:
                    return s["at"]
        when, _ = wait("cut %d reaches the page" % n, 3, changed, 0.002)
        out.append((when - at) / 1000)
        time.sleep(random.uniform(0.03, 0.12))
    return out


def run(browser, held):
    probe = server()
    held.append(lambda: probe.stop())
    phone = browser.context()
    page = browser.page(phone)
    probe.ask("cut 2")
    probe.ask("preview 3")

    print("pairing and the first light")
    code = probe.ask("pair viewer")["code"]
    page.open(probe.url + "/tally/1?lang=en#pair=" + code)
    wait("the paired phone gets its light", 10, lambda: is_kind(page, "idle"))
    check("the pairing code left the address", code not in page.run("location.href") and "/tally" in page.run("location.pathname"), page.run("location.pathname+location.search"))
    page.seen.clear()
    page.open(probe.url + "/tally/1?lang=en")
    first = wait("a first light", 5, lambda: [s for s in page.seen if s.get("cards")])[0][0]
    check("the page starts unknown", [c["kind"] for c in first["cards"]] == ["lost"], first["cards"][0]["word"])
    expect(page, "idle", "an input that is not in use is off")
    for width, height in ((390, 844), (844, 390), (320, 568)):
        page.resize(width, height)
        time.sleep(0.2)
        fits(page, "phone %dx%d" % (width, height))
    page.resize(390, 844)

    print("lights follow the show")
    probe.ask("cut 1")
    c = expect(page, "program", "Program is red")
    check("the light says so in words", c["word"] == "On air" and c["name"] == "#1 \u00b7 Camera 1" and page.run("document.title").startswith("On air"), page.run("document.title"))
    probe.ask("cut 2")
    probe.ask("preview 1")
    expect(page, "preview", "Preview is green")
    probe.ask("preview 3")
    expect(page, "idle", "neither is off")
    probe.ask("rename 1 Jib <left> & \"crane\"")
    wait("the new name", 2, lambda: page.run(LOOK)["name"] == "#1 \u00b7 Jib <left> & \"crane\"")
    check("a rename reaches the page as plain text", True, page.run(LOOK)["name"])
    wait("confirmations are answered", 3, lambda: any(u.endswith("/tally/seen") and r["status"] == 204 for u, r in page.responses.items()))
    events = [r for u, r in page.responses.items() if "/tally/events" in u][-1]
    heads = {k.lower(): v for k, v in events["headers"].items()}
    check("the stream has its type and is not stored", events["mimeType"] == "text/event-stream" and "no-store" in heads.get("cache-control", ""), heads.get("cache-control"))

    print("latency over %d cuts" % CUTS)
    page.seen.clear()
    ms = latency(probe, page, CUTS)
    ordered = sorted(ms)
    numbers = "cut to DOM change over loopback: median %.1f ms, 95%% %.1f ms, worst %.1f ms of %d" % (
        statistics.median(ms), ordered[int(len(ms) * 0.95) - 1], ordered[-1], len(ms))
    check("every cut shows within a quarter second", ordered[-1] < 250, numbers)
    page.clean("healthy phone")

    if probe.kind == "daemon":
        probe.ask("preview 1")
        expect(page, "preview", "ready for a cut from the command line")
        probe.cut()
        expect(page, "program", "freemix-cli's Cut turns the phone red")
        probe.ask("cut 2")

    print("full screen")
    probe.ask("cut 1")
    expect(page, "program", "red again")
    page.press("#lights")
    full = wait("full window", 3, lambda: page.run("document.getElementById('tally').classList.contains('full')&&[!!document.fullscreenElement,document.fullscreenEnabled]"))[0]
    c = page.run(LOOK)
    check("a tap fills the window with the light", c["box"][0] <= 1 and c["box"][1] <= 1 and c["box"][2] >= c["view"][0] - 1 and c["box"][3] >= c["view"][1] - 1,
          "document.fullscreenElement is %s, light %s in %s" % ("set" if full[0] else "not set", [round(v) for v in c["box"]], c["view"]))
    if full[1]:
        check("the Fullscreen API was entered", full[0])
    check("the page asked to keep the screen awake", page.wakes, "headless Chromium answered %r" % page.wakes[0]["wake"])
    page.press("#lights")
    wait("the window comes back", 3, lambda: page.run("!document.getElementById('tally').classList.contains('full')&&!document.fullscreenElement"))
    check("a second tap leaves full screen", True)
    page.clean("full screen")

    print("a stalled server")
    page.seen.clear()
    probe.send("stall 9000")
    start = time.monotonic()
    wait("unknown while the server is stalled", SILENCE + 1.5, lambda: is_kind(page, "lost"))
    took = time.monotonic() - start
    lost = expect(page, "lost", "a stalled server means unknown, not red")
    check("within the documented %.0f s" % SILENCE, took <= SILENCE + 0.5, "%.2f s, %r" % (took, lost["say"]))
    since = [s for s in page.seen if s.get("cards")][-1]["at"]
    probe.answer()
    woke, ended = time.monotonic(), time.time() * 1e6
    wait("red after the stall", BACKOFF + SILENCE, lambda: is_kind(page, "program"))
    back = time.monotonic() - woke
    check("the page reconnects by itself after the stall", back <= BACKOFF, "%.2f s" % back)
    check("no red was shown while the server was stalled", not [s for s in reds(page, since) if s["at"] < ended],
          "%.1f s without a light" % ((ended - since) / 1e6))
    page.clean("stalled server", faults=True)

    print("a killed server")
    probe.send("stall 1")
    probe.answer()
    page.seen.clear()
    start = time.monotonic()
    probe.kill()
    wait("unknown after the kill", SILENCE + 1, lambda: is_kind(page, "lost"))
    check("a killed server means unknown", True, "%.2f s" % (time.monotonic() - start))
    time.sleep(3)
    expect(page, "lost", "it stays unknown while the server is away")
    page.resize(320, 568)
    expect(page, "lost", "and is whole on a small phone")
    page.resize(390, 844)
    check("no red after the kill", not [s for s in page.seen if s.get("cards") and s["cards"][0]["kind"] == "program"])
    probe.start()
    start = time.monotonic()
    wait("the restarted server's light", BACKOFF + 3, lambda: is_kind(page, "program"))
    check("a paired phone finds the restarted server by itself", True, "%.2f s, red again" % (time.monotonic() - start))
    probe.ask("cut 2")
    probe.ask("preview 1")
    expect(page, "preview", "and follows it")
    page.clean("killed server", faults=True)

    print("a revoked sign-in")
    probe.ask("cut 1")
    expect(page, "program", "red before the revocation")
    page.seen.clear()
    start = time.monotonic()
    probe.ask("revoke")
    wait("the sign-in page", 5, lambda: page.safe("!document.getElementById('tally')&&!!document.querySelector('form#pair input[name=code]')"))
    check("a revoked phone loses the light and is asked to sign in", True, "%.2f s, %r" % (time.monotonic() - start, page.run("document.querySelector('[role=alert]').textContent")))
    check("the sign-in form still knows the input", page.run("document.querySelector('form#pair input[name=follow]').value") == "1")
    time.sleep(1.5)
    check("no light comes back", page.run("!document.querySelector('.tally')") and not [s for s in page.seen if s.get("cards") and s["cards"][0]["kind"] == "program"])
    page.clean("revoked phone", faults=True)
    page.close()

    print("in Spanish")
    es = browser.page(browser.context(), 320, 568)
    es.sign_in(probe.url + "/tally/1?lang=en", probe.hello["viewer"])
    for number, kind, word in ((1, "program", "Al aire"), (2, "preview", "Vista previa"), (3, "idle", "En espera"), (99, "idle", "No est\u00e1 en la producci\u00f3n")):
        if number == 1:
            probe.ask("preview 2")
        es.open(probe.url + "/tally/%d?lang=es" % number)
        wait("%s in Spanish" % kind, 3, lambda: (es.run(LOOK) or {}).get("word") == word)
        expect(es, kind, "input %d on a small phone" % number)
    es.clean("Spanish")
    es.close()

    print("shortcuts")
    probe.ask("cut 2")
    probe.ask("preview 1")
    mixer = browser.page(browser.context(), 1024, 700, False)
    probe.enter(mixer, probe.url + "/tally/3?lang=en", "operator")
    mixer.open(probe.url + "/tally/3?lang=en")
    expect(mixer, "idle", "an operator's page")
    revision = probe.ask("state")["revision"]
    mixer.type("c")
    wait("the question", 1, lambda: "again" in mixer.run("document.getElementById('ask').textContent"))
    time.sleep(CONFIRM + 0.3)
    check("one press of C only asks, and the question expires", mixer.run("document.getElementById('ask').textContent") == "" and probe.ask("state")["revision"] == revision)
    mixer.type("p")
    expect(mixer, "preview", "P puts this input on Preview")
    mixer.type("c")
    time.sleep(0.1)
    mixer.type("c")
    expect(mixer, "program", "C twice cuts it to Program")
    order = []
    mixer.run("document.activeElement.blur()")
    for _ in range(25):
        mixer.key("Tab")
        at = mixer.run("document.activeElement===document.body?'':document.activeElement.id||document.activeElement.textContent.trim().slice(0,30)")
        order.append(at)
        # Firefox would go on into its own toolbar.
        if at == "full":
            break
    check("Tab reaches every control, in the order they are seen", [i for i in order if i in ("pvw", "cut", "full")] == ["pvw", "cut", "full"], " > ".join(order))
    mixer.run("document.getElementById('cut').focus()")
    probe.ask("preview 2")
    for _ in range(2):
        mixer.key("Enter")
        time.sleep(0.1)
    wait("the cut by keyboard", 2, lambda: probe.ask("state")["program"] == 2)
    check("Enter twice on the Cut button cuts", True)
    mixer.clean("shortcuts")
    mixer.close()
    watcher = browser.page(browser.context())
    watcher.sign_in(probe.url + "/tally/3?lang=en", probe.hello["viewer"])
    watcher.open(probe.url + "/tally/3?lang=en")
    revision = probe.ask("state")["revision"]
    watcher.type("pcc")
    time.sleep(0.3)
    check("a viewer has no such buttons or keys", watcher.run("!document.getElementById('cut')&&!document.getElementById('pvw')") and probe.ask("state")["revision"] == revision)
    watcher.close()
    probe.ask("cut 1") if probe.ask("state")["program"] != 1 else None

    print("a desktop window")
    desk = browser.context()
    wide = browser.page(desk, 1440, 900, False)
    wide.sign_in(probe.url + "/tally/1?lang=en", probe.hello["viewer"])
    wide.open(probe.url + "/tally/1?lang=en")
    expect(wide, "program", "red on a desktop")
    fits(wide, "desktop 1440x900")
    wide.open(probe.url + "/tally?lang=en")
    wait("the board", 3, lambda: wide.run("document.querySelectorAll('.tally.program').length===1&&document.querySelectorAll('.tally').length===%d" % probe.inputs))
    check("the board shows every input and one red", True)
    wide.clean("desktop")
    wide.close()

    print("a full house")
    crowd = []
    while len(crowd) < PAGES:
        one = browser.context()
        door = browser.page(one)
        door.sign_in(probe.url + "/tally/1?lang=en", probe.hello["viewer"])
        crowd.append(door)
        for _ in range(PER_SIGN_IN - 1):
            more = browser.page(one)
            more.open(probe.url + "/tally/1?lang=en")
            crowd.append(more)
    for n, one in enumerate(crowd):
        wait("page %d is live" % (n + 1), 5, lambda: is_kind(one, "program"))
    check("%d pages from %d sign-ins are live at once" % (PAGES, PAGES // PER_SIGN_IN), True)
    late = browser.page(browser.context())
    late.sign_in(probe.url + "/tally/1?lang=en", probe.hello["viewer"])
    wait("the late page says why", 8, lambda: "Too many tally pages" in (late.safe("document.getElementById('link').textContent") or ""))
    refused = [r["status"] for u, r in late.responses.items() if "/tally/events" in u]
    c = expect(late, "lost", "page 33 is refused and shows no color")
    check("page 33 got 503 and says so", 503 in refused, c["say"])
    probe.ask("cut 2")
    for n, one in enumerate(crowd):
        wait("page %d follows a cut" % (n + 1), 3, lambda: is_kind(one, "preview") or is_kind(one, "idle"))
    check("all %d pages follow a cut" % PAGES, True)
    crowd[5].close()
    wait("a freed place", BACKOFF + 5, lambda: is_kind(late, "preview") or is_kind(late, "idle"))
    check("page 33 gets in by itself when a page closes", True)
    late.clean("page 33", faults=True)
    crowd[0].clean("one of the crowd")
    return numbers


if __name__ == "__main__":
    story(run)
