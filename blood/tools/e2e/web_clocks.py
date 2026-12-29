"""The Clocks page as an operator on a tablet and a graphics desk use it. An administrator's key does not sign in to a browser,
so no page here does both. Every step is checked at the show itself."""
import json, os, re, time
import web_axe, web_daemon
from web_cdp import check, story, wait

MARKUP = "<img src=x onerror=window.__bad=1>"


class Show(web_daemon.Daemon):
    """The demo with a score bug that also has a period, and a countdown of ten minutes."""

    def make_title(self):
        self.agent("designs.create", {"title": str(self.title), "name": "Bug", "preset": "score_bug", "width": 1920, "height": 1080}, "edit")
        self.agent("designs.putField", {"title": str(self.title), "field": "90", "name": "Period", "exposed": True, "text": "Q1"}, "edit")
        self.agent("clocks.create", {"clock": "7", "name": "Game " + MARKUP, "kind": "count_down", "format": "ms", "preset_ms": 600000}, "edit")

    def clock(self):
        return next(c for c in self.agent("clocks.list", {})["clocks"] if str(c["clock"]) == "7")

    def bug(self):
        """`agent` adds what an order needs to its values, which a question refuses."""
        return json.loads(self.cli("agent", "call", "titles.get", json.dumps({"title": str(self.title)}), "--control", "127.0.0.1:%d" % self.control, "--grant", "graphics-read"))

    def fields(self):
        return {r["name"]: r["text"] if r.get("number") is None else r["number"] for r in self.bug()["fields"]}

    def score(self):
        f = self.fields()
        return "%s-%s %s" % (f["Home score"], f["Away score"], f["Period"])

    def revision(self):
        return self.status()["revision"]


def run(browser, held):
    show = Show(media=("--sim", "--locale-dir", os.path.abspath("locale")))
    held.append(show.stop)
    status, _ = show.api("GET", "/clocks")
    check("the server has the page", status == 200, status)

    def enter(role, wide, high, phone, lang="en"):
        page = browser.page(browser.context(), wide, high, phone)
        show.enter(page, show.url + "/clocks?lang=" + lang, role)
        page.open(show.url + "/clocks?lang=" + lang)
        wait("the %s's page is live" % role, 10, lambda: page.safe("document.getElementById('desk').dataset.link==='live'"))
        page.run("(window.__same=document.querySelector('#desk'),1)")
        return page

    tablet, desk = enter("operator", 834, 1112, True), enter("graphics", 1280, 900, False)
    text = lambda page, css: page.run("(document.querySelector(%s)||{innerText:''}).innerText" % json.dumps(css))
    said = lambda page: page.run("document.getElementById('say').textContent")
    button = lambda op, on="": "[data-op=%s]%s" % (op, "[data-on='%s']" % on if on else "")
    off = lambda page, css: page.run("(b=>b.getAttribute('aria-disabled')==='true'?b.title:'')(document.querySelector(%s))" % json.dumps(css))
    state = lambda page: text(page, "[data-clock='7'] .state")
    shown = lambda page: text(page, "[data-clock='7'] .big")
    board = lambda page: "%s-%s %s" % tuple(text(page, "#now-" + n) for n in ("home", "away", "period"))

    def press(page, css):
        page.run("(b=>{const d=b.closest('details');if(d)d.open=true;return 1})(document.querySelector(%s))" % json.dumps(css))
        page.press(css)

    check("both pages show the clock and the score", shown(tablet) == shown(desk) == "10:00" and board(tablet) == board(desk) == "0-0 Q1", [shown(tablet), board(desk)])
    check("markup in a name is text", MARKUP in text(tablet, "#clock-7") and not tablet.run("window.__bad||document.querySelectorAll('#desk img').length"))

    # The tablet runs the clock; the other page follows.
    check("Pause says why it is off", "not running" in off(tablet, button("clock-pause")), off(tablet, button("clock-pause")))
    press(tablet, button("clock-start"))
    wait("the clock runs in the show", 10, lambda: show.clock()["state"].lower() == "running")
    _, took = wait("the other page sees it run", 5, lambda: state(desk) == "Running")
    check("the other page sees it run", True, "%.2f s" % took)
    first = shown(desk)
    wait("its time moves", 5, lambda: shown(desk) != first)
    wait("Start says that it runs already", 5, lambda: "running already" in off(tablet, button("clock-start")))
    check("graphics reads why the clock is not theirs", "only an operator" in off(desk, button("clock-pause")), off(desk, button("clock-pause")))
    press(tablet, button("clock-pause"))
    wait("the pause reaches the other page", 10, lambda: state(desk) == "Paused" and show.clock()["state"].lower() == "paused")
    held_at = show.clock()["value_ms"]
    press(tablet, button("clock-adjust", "60000"))
    wait("a minute more", 10, lambda: show.clock()["value_ms"] != held_at)
    press(tablet, button("clock-adjust", "-1000"))
    wait("a second less", 10, lambda: show.clock()["value_ms"] != held_at + 60000)
    check("each press counted once", show.clock()["value_ms"] == held_at + 59000, show.clock()["value_ms"] - held_at)

    # A time typed while the pages follow the show, sent with Enter.
    tablet.run("(b=>{const d=b.closest('details');d.open=true;d.querySelector('input').focus();return 1})(document.querySelector(%s))" % json.dumps(button("clock-set")))
    tablet.type("12:3")
    time.sleep(1.5)
    tablet.type("0")
    check("typed text stays while the page follows", tablet.run("document.activeElement.value") == "12:30", tablet.run("document.activeElement.value||''"))
    tablet.key("Enter")
    wait("the typed time is set", 10, lambda: show.clock()["value_ms"] == 750000)
    wait("both pages show it", 5, lambda: shown(tablet) == shown(desk) == "12:30")
    tablet.run("(b=>{const d=b.closest('details');d.open=true;d.querySelector('input').focus();return 1})(document.querySelector(%s))" % json.dumps(button("clock-set")))
    tablet.type("soon")
    before = show.revision()
    tablet.key("Enter")
    wait("a time that is none is refused in words", 5, lambda: said(tablet).startswith("Enter a time such as"))
    check("and nothing was sent", show.clock()["value_ms"] == 750000 and show.revision() == before)
    press(tablet, button("clock-reset"))
    wait("the clock is back at its start", 10, lambda: show.clock()["value_ms"] == 600000 and state(desk) == "At its start")

    # Scores: for graphics; an operator sees them and why they are not theirs.
    check("an operator reads why the score is off", "only graphics or an administrator" in off(tablet, button("score-home", "1")), off(tablet, button("score-home", "1")))
    press(desk, button("score-home", "2"))
    _, took = wait("the tablet sees the score", 10, lambda: board(tablet) == "2-0 Q1")
    check("the tablet sees the score", show.score() == "2-0 Q1", "%.2f s" % took)
    press(desk, button("score-away", "3"))
    wait("the away score", 10, lambda: board(desk) == "2-3 Q1")
    press(desk, button("score-away", "-1"))
    wait("a point back", 10, lambda: board(desk) == "2-2 Q1")
    press(desk, button("period-step", "1"))
    wait("the next period, written as the title writes it", 10, lambda: board(tablet) == "2-2 Q2")
    check("the show has the same", show.score() == "2-2 Q2", show.score())

    # Two pages press at the same moment for the same goal: it counts once.
    twice = desk.run("""(async()=>{const d=document.getElementById('desk'),b=document.querySelector("[data-op=score-home][data-on='1']"),r=b.closest('[data-row]');
        const send=n=>fetch('/desk/do',{method:'POST',body:new URLSearchParams({page:'/clocks',csrf:d.dataset.key,op:'score-home',on:'1',title:r.dataset.title,seen:b.dataset.seen,
        sport:'basketball',once:n.repeat(32)})}).then(a=>a.json());return (await Promise.all([send('a'),send('b')])).map(a=>[a.ok,a.why])})()""")
    check("one goal pressed on two pages counts once", sorted(a[0] for a in twice) == [False, True] and show.score() == "3-2 Q2", [twice, show.score()])
    wait("both pages agree", 5, lambda: board(desk) == board(tablet) == "3-2 Q2")

    # In Arabic the page runs from right to left. A sign still stands before its number, and every refusal is in Arabic.
    arabic = enter("graphics", 1280, 900, False, "ar")
    signs = """(bare=>[...document.querySelectorAll('[data-op=clock-adjust],[data-op=score-home]')].map(b=>{if(bare)b.removeAttribute('dir');
        const at=i=>{const r=document.createRange();r.setStart(b.firstChild,i);r.setEnd(b.firstChild,i+1);return r.getBoundingClientRect().left};return [b.textContent,at(0)<at(1)]}))"""
    drawn = arabic.run(signs + "(false)")
    check("signs stand before their numbers in Arabic", arabic.run("document.documentElement.dir") == "rtl" and len(drawn) == 8 and all(ok for _, ok in drawn), drawn)
    bare = arabic.run(signs + "(true)")
    check("which they would not by themselves", not all(ok for _, ok in bare), bare)
    got = show.bug()
    show.agent("titles.setFields", {"title": str(show.title), "titleRevision": got["titleRevision"], "fields": [{"field": "90", "text": "Overtime"}]}, "edit")
    wait("the period is a word", 10, lambda: board(arabic) == "3-2 Overtime")
    press(arabic, button("period-step", "1"))
    wait("a period that is no number is refused", 5, lambda: said(arabic))
    check("in Arabic", not re.search("[A-Za-z]", said(arabic)), said(arabic))
    arabic.run("(b=>{const d=b.closest('details');d.open=true;d.querySelector('input').focus();return 1})(document.querySelector(%s))" % json.dumps(button("period-set")))
    arabic.type("2")
    arabic.key("Enter")
    wait("a typed number mends it", 10, lambda: show.score() == "3-2 Q2" and board(desk) == "3-2 Q2")
    arabic.clean("Arabic")

    # On air on an overlay the score still changes; on Program it cannot, and the page says why.
    got = show.bug()
    show.agent("titles.take", {"title": str(show.title), "titleRevision": got["titleRevision"], "channel": 1}, "switch")
    wait("the page says it is on air", 10, lambda: "On air, overlay 1" in text(desk, "[data-row=board]"))
    press(desk, button("score-home", "3"))
    wait("a goal on air", 10, lambda: show.score() == "6-2 Q2")
    show.agent("titles.takeOff", {"title": str(show.title)}, "switch")
    show.switch("preview", {"input": show.title})
    show.switch("cut")
    wait("on Program the score is off, and says why", 10, lambda: "on Program" in off(desk, button("score-home", "1")))
    show.switch("cut")
    wait("off Program it is on again", 10, lambda: off(desk, button("score-home", "1")) == "")

    if browser.version.startswith("Chrome"):
        tool = web_axe.axe()
        for page, name in ((desk, "graphics desk"), (tablet, "operator")):
            page.run("document.querySelectorAll('#desk details').forEach(d=>d.open=true);1")
            page.run(tool + ";1")
            bad = page.run(web_axe.LOOK)["bad"]
            check("axe-core finds nothing on the %s's page" % name, not bad, "; ".join(bad)[:900])

    press(desk, button("score-zero"))
    wait("a new game", 10, lambda: board(tablet) == "0-0 Q2" and show.score() == "0-0 Q2")

    # A viewer's own session and key, with the request that an operator's page sends.
    phone = enter("viewer", 390, 844, True, "es")
    check("a viewer sees the clock and why it is off", shown(phone) == "10:00" and "solo un operador" in off(phone, button("clock-start")) and "Bug" not in text(phone, "#desk"), off(phone, button("clock-start")))
    before = show.revision()
    sent = phone.run("""(async()=>{const d=document.getElementById('desk'),r=document.querySelector("[data-clock='7']");const a=await fetch('/desk/do',{method:'POST',body:new URLSearchParams({
        page:'/clocks',csrf:d.dataset.key,op:'clock-start',clock:'7',print:r.dataset.print,once:'c'.repeat(32)})});return (await a.json()).ok})()""")
    check("a viewer cannot start it", sent is False and show.clock()["state"].lower() == "idle" and show.revision() == before, sent)
    for page, name in ((tablet, "operator"), (desk, "graphics desk"), (phone, "viewer")):
        wide = page.run("[document.documentElement.scrollWidth,innerWidth]")
        check("the %s's page fits and never reloaded" % name, wide[0] <= wide[1] and page.run("window.__same===document.querySelector('#desk')"), wide)
        page.clean(name)
    return "%s page rounds" % desk.run("document.getElementById('desk').dataset.round")


story(run)
