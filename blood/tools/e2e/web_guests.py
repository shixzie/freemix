"""The Guests page as an operator uses it. Every step is checked at the lobby itself."""
import http.client, itertools, json, os, secrets, ssl, threading, time
import web_axe, web_cdp, web_daemon
from web_cdp import Failed, check, story, wait

READY = {"camera": "Ready", "microphone": "Ready", "speaker": "Ready", "audio_on": True, "video_on": True,
         "round_trip_ms": 40, "echo_loss_db10": None, "jitter_ms": 7, "loss_permille": 12, "send_kbps": 900, "receive_kbps": 800}


class Show(web_daemon.Daemon):
    """The demo with one silent colour input that may carry guests."""

    def __init__(self):
        super().__init__(tls=True, media=("--native-media",))
        self.stop()
        self.link = None
        path = os.path.join(self.bundle, "project.json")
        with open(path) as f:
            whole = json.load(f)
        p = whole["project"]
        for rows, key in (("inputs", "id"), ("input_audio_strips", "input")):
            one = json.loads(json.dumps(next(r for r in p[rows] if r[key]["value"] == 1)))
            one[key] = {"value": 90}
            if rows == "inputs":
                one.update(name="Guest input", kind="Color")
            p[rows].append(one)
        with open(path, "w") as f:
            json.dump(whole, f)
        self.media += ["--guest-voice", "90"]
        self.start()

    def lobby(self, *words, key="admin"):
        return self.cli("remote", "127.0.0.1:%d" % self.control, *words, key=key)

    def people(self):
        return {p["guest"]: p for p in json.loads(self.lobby("guests", "--json"))["people"]}


class Guest(threading.Thread):
    def __init__(self, show, code, name):
        super().__init__(daemon=True)
        self.show, self.name_, self.token, self.last, self.over = show, name, None, None, ""
        self.chat, self.cursor = [], 0
        seat = self.post("claim", {"code": code, "name": name, "key": secrets.token_hex(32)})
        if "token" not in seat:
            raise Failed("%s was not let in: %s" % (name, seat))
        self.token, self.id = seat["token"], seat["guest"]
        self.epoch = self.post("link", {})["epoch"]
        self.act({"Report": {"report": READY}})
        self.start()

    def post(self, path, body):
        link = http.client.HTTPSConnection("127.0.0.1", self.show.port, timeout=10, context=ssl.create_default_context(cafile=self.show.ca))
        head = {"Content-Type": "application/json", "Origin": "https://127.0.0.1:%d" % self.show.port}
        if self.token:
            head["Authorization"] = "Bearer " + self.token
        link.request("POST", "/v1/guest/" + path, json.dumps(body), head)
        answer = link.getresponse()
        text = answer.read()
        link.close()
        return json.loads(text)

    def act(self, what):
        return self.post("act", {"epoch": self.epoch, "act": what})

    def run(self):
        while not self.over:
            try:
                got = self.post("poll", {"epoch": self.epoch, "after": self.cursor, "signals_after": 0})
                if "refusal" in got:
                    self.over = got["refusal"]
                    return
                self.last = got
                self.cursor = got["chat"]["cursor"]
                self.chat += [m for m in got["chat"]["rows"] if m["sender"] != self.id]
                self.act({"Pong": {"probe": got["probe"]}})
            except OSError:
                pass
            time.sleep(0.7)


def run(browser, held):
    show = web_cdp.MADE.pop()
    page = browser.page(browser.context(), 1280, 900, False)
    show.enter(page, show.url + "/guests?lang=en", "operator")
    page.open(show.url + "/guests?lang=en")
    text = lambda at="#desk": page.run("(document.querySelector(%s)||{innerText:''}).innerText" % json.dumps(at))
    alive = lambda: page.safe("document.getElementById('desk').dataset.link==='live'")
    wait("the page is live", 10, alive)
    check("a closed lobby says so, and who opens it", "The lobby is closed" in text() and "Studio" in text(), text()[:200])

    show.lobby("guest", "open")
    codes = [json.loads(show.lobby("guest", "invite", "name:" + n, "--json"))["invitation"]["code"] for n in ("Ana", "Bo", "Spare")]
    wait("the page counts the links", 10, lambda: text("#links") == "3")
    check("no link is in the page", not any(c in page.run("document.documentElement.outerHTML") for c in codes) and "Spare" not in text())
    for role in ("operator", "viewer"):
        for words in (("guest", "open"), ("guest", "invite", "name:x")):
            try:
                show.lobby(*words, key=role)
                check("%s is refused %s" % (role, words[1]), False)
            except Failed as why:
                check("%s is refused %s" % (role, words[1]), "needs admin access" in str(why), str(why)[-120:].strip())

    ana, bo = Guest(show, codes[0], "Ana"), Guest(show, codes[1], "Bo")
    at = lambda g: "[data-guest='%d']" % g.id
    wait("both wait on the page", 10, lambda: "Ana" in text() and "Bo" in text() and text("#links") == "1")
    wait("health arrives", 10, lambda: "1.2 %" in text(at(ana)) and "7 ms" in text(at(ana)))
    page.run("(window.__same=document.querySelector('#desk'),1)")

    def press(guest, op):
        page.run("(()=>{const b=document.querySelector(%s);const d=b.closest('details');if(d)d.open=true;b.scrollIntoView({block:'center'});return 1})()"
                 % json.dumps("%s [data-op=%s]" % (at(guest), op)))
        page.press("%s [data-op=%s]" % (at(guest), op))

    grant = lambda g: show.people()[g.id]["grant"]
    press(ana, "guest-admit")
    wait("Ana is admitted", 10, lambda: show.people()[ana.id]["slot"])
    check("admitted with microphone and camera", grant(ana)["audio"] and grant(ana)["video"], grant(ana))
    press(bo, "guest-admit-hold")
    wait("Bo is admitted", 10, lambda: show.people()[bo.id]["slot"])
    check("admitted on hold", not grant(bo)["audio"] and not grant(bo)["video"], grant(bo))
    wait("the page shows both as admitted", 10, lambda: "Nobody" in text("[data-row=waiting]"))

    # By keyboard alone, and the focus stays while the page follows the show.
    page.run("(document.querySelector(%s).focus(),1)" % json.dumps(at(ana) + " [data-op=guest-mic]"))
    page.key("Enter")
    wait("Ana is muted", 10, lambda: not grant(ana)["audio"])
    check("muting leaves the camera", grant(ana)["video"], grant(ana))
    wait("the switch follows", 10, lambda: page.run("document.querySelector(%s).getAttribute('aria-pressed')" % json.dumps(at(ana) + " [data-op=guest-mic]")) == "false")
    check("the focus stayed on the switch", page.run("document.activeElement.dataset.op||''") == "guest-mic")

    # A name is typed while the page follows; somebody else's press must not take it away.
    page.run("(()=>{const d=document.querySelector(%s).closest('details');d.open=true;const i=d.querySelector('input');i.focus();i.select();return 1})()" % json.dumps(at(ana) + " [data-op=guest-rename]"))
    page.type("Ana Ruiz")
    show.lobby("guest", "mic", str(bo.id), "on")
    wait("the page saw the other change", 10, lambda: page.run("document.querySelector(%s).getAttribute('aria-pressed')" % json.dumps(at(bo) + " [data-op=guest-mic]")) == "true")
    check("typed text stays", page.run("document.activeElement.value") == "Ana Ruiz", page.run("document.activeElement.value||''"))
    page.key("Enter")
    wait("the new name is on the guest's own page", 10, lambda: ana.last and ana.last["name"] == "Ana Ruiz")
    wait("and on ours", 10, lambda: "Ana Ruiz" in text(at(ana)))

    page.run("(()=>{const d=document.querySelector(%s).closest('details');d.open=true;const [p,s]=d.querySelectorAll('select');for(const [n,v] of [[p,'input-1'],[s,'aux-2']]){n.value=v;n.dispatchEvent(new Event('change',{bubbles:true}))}return 1})()"
             % json.dumps(at(ana) + " [data-op=guest-return]"))
    press(ana, "guest-return")
    back = lambda: (lambda p: json.dumps([p["video"], p["audio"]]))(show.people()[ana.id])
    try:
        wait("the return is set", 10, lambda: "Input" in back() and "Aux" in back())
    except Failed as why:
        raise Failed("%s: %s; the page says %r" % (why, back(), text("#say") or page.run("document.getElementById('say').textContent")))
    check("the return is set", True, back())

    # Messages: by keyboard, to one and to all; markup is text on both sides; an answer comes back.
    say = "#desk [data-row=chat]"
    markup = "<img src=x onerror=window.__bad=1> on in ten"
    def write(whom, body):
        page.run("(()=>{const s=document.querySelector('%s select');s.value='%s';s.dispatchEvent(new Event('change',{bubbles:true}));document.querySelector('%s input').focus();return s.value})()" % (say, whom, say))
        page.type(body)
        page.key("Enter")
    heard = lambda g: [m["body"] for m in g.chat]
    # Every ten seconds the daemon folds the journal and keeps only the receipts, which have to say whom a message went to.
    # It is read while the messages go too, for the words that no reading may have.
    logs = []
    def journal():
        with open(os.path.join(show.bundle, "journal", "journal.log")) as f:
            log = f.read()
        if log not in logs[-1:]:
            logs.append(log)
        return log
    write("guest-%d" % ana.id, markup)
    wait("Ana reads it", 10, lambda: journal() and heard(ana) == [markup])
    wait("the page shows it", 10, lambda: "on in ten" in text("#chat"))
    check("as text, for Ana alone", markup in text("#chat") and not page.run("window.__bad||document.querySelectorAll('#chat img').length") and not heard(bo), text("#chat"))
    # The journal has to be on the disk first. The page asks for about ten seconds, thirty if no answer comes at all.
    def answered(name, good):
        try:
            wait(name, 30, lambda: journal() and page.run(good))
        except Failed as why:
            raise Failed("%s; the page says %r" % (why, page.run("document.getElementById('say').textContent")))
    answered("the field is empty again", "document.querySelector('%s input').value===''" % say)
    write("everyone", "Stand by")
    wait("both read it", 10, lambda: heard(ana)[-1:] == ["Stand by"] and heard(bo) == ["Stand by"])
    # One message at a time: while this one has no answer the page takes no other.
    answered("the field is empty after the one to everyone", "document.querySelector('%s input').value===''" % say)
    bo.act({"Say": {"to": {"Guest": {"guest": 1}}, "body": "Ready <b>now</b>"}})
    wait("Bo's answer is on the page, newest first", 10, lambda: "Ready <b>now</b>" in text("#chat p"))
    field = "document.querySelector('%s input').value" % say
    lines = 0
    while lines < 9:
        write("everyone", "line %d" % lines)
        answered("an answer to line %d" % lines, "%s===''||document.getElementById('say').textContent.startsWith('Too many')" % field)
        if page.run(field):
            break
        lines += 1
    check("too many messages in ten seconds are refused, and the refused one stays in the field", lines < 6 and page.run(field) == "line %d" % lines, "after %d" % lines)
    wait("those that went out arrived, and no other", 10, lambda: heard(ana)[2:] == ["line %d" % n for n in range(lines)])
    # The command line writes to guests as well, by the same record in the journal. Nobody else writes to Bo alone.
    # Its key is the administrator's, so the page's operator, who has just written too much, does not count for it.
    show.lobby("guest", "say", str(bo.id), "From the desk")
    wait("Bo reads what the command line wrote", 10, lambda: journal() and heard(bo)[-1:] == ["From the desk"])
    # The last reading comes after a fold that took these messages: until then their records stand there whole. The daemon
    # folds together with an order, once ten seconds have gone, so there have to be orders.
    names = itertools.count(1)
    def folded():
        show.ask("rename 2 Side %d" % next(names))
        end = time.monotonic() + 1
        while "Mutation" in journal():
            if time.monotonic() > end:
                return False
            time.sleep(0.05)
        return True
    wait("the journal is folded", 40, folded)
    last = logs[-1]
    words = ["guest_say_%d" % ana.id, "guest_say_%d" % bo.id, "guest_say_group_1"]
    told = "read %d states; %s; in the last one: %s; it begins with sequence %s" % (len(logs), {w: sum(w in log for log in logs) for w in words},
        {w: w in last for w in words}, last[9:200].partition('"sequence":')[2].partition(",")[0])
    check("the journal has the operator and whom they wrote to", all(w in last for w in words) and "guest say result peer-" in last, told)
    check("the journal never has the words", not any(said in log for log in logs for said in ("on in ten", "Stand by", "From the desk")), told)
    check("speaking is left to the intercom", page.run("!!document.querySelector('#desk a[href^=\"/listen\"]')") and "On no intercom channel" in text(at(ana)))

    press(ana, "guest-hold")
    wait("Ana is on hold", 10, lambda: not grant(ana)["video"] and not grant(ana)["audio"])
    check("held, still connected", show.people()[ana.id]["connected"] and not ana.over)
    page.clean("lobby")
    if browser.version.startswith("Chrome") and os.path.exists(web_axe.FILE):
        # With people, messages and every part open, in both layouts and both languages.
        tool = web_axe.axe()
        for lang, wide in (("en", True), ("es", False)):
            seen = browser.page(browser.context(), *((1280, 900) if wide else (390, 844)), not wide)
            show.enter(seen, show.url + "/guests?lang=" + lang, "operator")
            seen.open(show.url + "/guests?lang=" + lang)
            seen.run("document.querySelectorAll('#desk details').forEach(d=>d.open=true);1")
            seen.run(tool + ";1")
            bad = seen.run(web_axe.LOOK)["bad"]
            check("axe-core finds nothing in the lobby (%s)" % lang, not bad, "; ".join(bad)[:900])

    press(bo, "guest-remove")
    wait("Bo's page is told", 10, lambda: bo.over)
    wait("Bo is gone from the page", 10, lambda: page.run("!document.querySelector(%s)" % json.dumps(at(bo))))
    check("the page never reloaded", page.run("window.__same===document.querySelector('#desk')"))
    wide = page.run("[document.documentElement.scrollWidth,innerWidth]")
    check("the page fits", wide[0] <= wide[1], wide)

    other = browser.page(browser.context(), 390, 844, True)
    show.enter(other, show.url + "/guests?lang=es", "viewer")
    other.open(show.url + "/guests?lang=es")
    seen = other.run("document.querySelector('#desk').innerText")
    # A viewer's own session and key, with the request that an operator's page sends.
    sent = other.run("""(async()=>{const d=document.getElementById('desk');const r=await fetch('/desk/do',{method:'POST',body:new URLSearchParams({page:'/guests',csrf:d.dataset.key,
        op:'guest-say',lobby:'%d',to:'everyone',body:'from a viewer',once:'0123456789abcdef0123456789abcdef'})});return (await r.json()).ok})()""" % json.loads(show.lobby("guests", "--json"))["lobby"])
    time.sleep(1)
    check("a viewer cannot write to a guest", sent is False and "from a viewer" not in heard(ana), sent)
    check("a viewer sees no guest", "Ana" not in seen and "operador" in seen, seen)
    other.clean("viewer")
    ana.over = "done"
    return "2 guests, %s page rounds" % page.run("document.getElementById('desk').dataset.round")


web_cdp.server = Show
story(run)
