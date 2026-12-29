"""Guidance and keyboard of the gateway pages in a real browser: Chromium, Firefox or WebKitGTK.

For every page: Chromium's accessibility tree gives each focusable node a name and a description (the other two do
not hand theirs out, so there the page's own labels are read), Tab reaches
every control once, in document order and with a visible outline, `?` opens the help, Escape closes it and the
focus returns. Then what keys, questions and fields do to the show.
"""
import json, os, time
from web_cdp import CHECKS, WORK, Failed, check, server, story, wait

KEYS = {"Tab": ("Tab", 9, None), "Enter": ("Enter", 13, "\r"), "Escape": ("Escape", 27, None), "Space": (" ", 32, " ")}

# Every control that a keyboard should reach, by Chromium's own rules for what is shown and in the tab order.
# Chromium does not enter a closed <details>.
MARK = r"""(()=>{const all=[...document.querySelectorAll('a[href],button,input,select,textarea,summary')].filter(e=>
  e.type!=='hidden'&&!e.disabled&&e.tabIndex>=0&&e.checkVisibility({visibilityProperty:true}));
  all.forEach((e,i)=>e.setAttribute('data-n',i));
  return all.map(e=>e.tagName.toLowerCase()+'|'+(e.getAttribute('value')||e.name||e.getAttribute('href')||'')+'|'+(e.textContent||'').trim().slice(0,30));})()"""

# Where the focus is and how it looks.
SEEN = r"""(()=>{const e=document.activeElement;if(!e||e===document.body||e===document.documentElement)return null;
  const s=getComputedStyle(e),r=e.getBoundingClientRect();
  return {n:e.hasAttribute('data-n')?Number(e.dataset.n):-1,id:e.id,tag:e.tagName,outline:s.outlineStyle!=='none'&&parseFloat(s.outlineWidth)>=2&&s.outlineColor!=='rgba(0, 0, 0, 0)',
    on:r.width>0&&r.height>0&&r.bottom>0&&r.top<innerHeight&&r.right>0&&r.left<innerWidth,said:e.outerHTML.slice(0,140)}})()"""


# The names and descriptions that the page itself gives, for a browser that does not hand out its accessibility tree.
LABELS = r"""(()=>{const word=e=>(e?e.textContent:'').replace(/\s+/g,' ').trim(),of=(e,a)=>(e.getAttribute(a)||'').split(/\s+/).filter(Boolean).map(i=>word(document.getElementById(i))).join(' ').trim();
  const out=[];for(const e of document.querySelectorAll('a[href],button,input,select,textarea,summary')){
    if(e.type==='hidden'||!e.checkVisibility({visibilityProperty:true}))continue;const off=e.disabled;
    const said=of(e,'aria-labelledby')||(e.getAttribute('aria-label')||'').trim()||[...(e.labels||[])].map(word).join(' ').trim()||(/^(A|BUTTON|SUMMARY)$/.test(e.tagName)?word(e)||[...e.querySelectorAll('img')].map(i=>i.alt).join(' '):'')||e.title||'';
    out.push({off,name:said,more:of(e,'aria-describedby')||e.getAttribute('aria-description')||e.title||'',html:e.outerHTML.slice(0,120)});}
  return out})()"""


def chromium(page):
    return hasattr(page, "session")


def key(page, name, modifiers=0):
    if not chromium(page):
        held = [code for bit, code in ((1, "\ue00a"), (2, "\ue009"), (4, "\ue03d"), (8, "\ue008")) if modifiers & bit]
        value = {"Tab": "\ue004", "Enter": "\ue006", "Escape": "\ue00c", "Space": " "}.get(name, name)
        steps = [{"type": "keyDown", "value": v} for v in held + [value]] + [{"type": "keyUp", "value": v} for v in [value] + held[::-1]]
        if hasattr(page, "act"):
            page.act("key", steps)
        else:
            page.ask("POST", "/actions", {"actions": [{"type": "key", "id": "k", "actions": steps}]})
        return
    if name in KEYS:
        k, code, text = KEYS[name]
    else:
        k, code, text = name, ord(name.upper()), name
    press = {"type": "keyDown" if text else "rawKeyDown", "key": k, "code": k if name in KEYS else "", "windowsVirtualKeyCode": code, "modifiers": modifiers}
    if text and not modifiers & 7:
        press.update(text=text, unmodifiedText=text)
    page.call("Input.dispatchKeyEvent", press)
    page.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": k, "windowsVirtualKeyCode": code, "modifiers": modifiers})


def back(page):
    """The keyboard is the page's again, should it be elsewhere."""
    if hasattr(page, "take_keyboard") and not page.run("document.hasFocus()"):
        page.take_keyboard()


def top(page):
    """Back to where a page starts: nothing has the focus."""
    back(page)
    # Tab goes on from where a focused element was, also once it is gone.
    page.run("(()=>{const s=document.createElement('span');s.tabIndex=-1;document.body.prepend(s);s.focus();s.remove();scrollTo(0,0)})()")


def tree(page, name):
    """Every node that can take the focus has a name and a description."""
    if not chromium(page):
        rows = page.run(LABELS)
        bad = [r for r in rows if not r["more"].strip() or not r["name"].strip()]
        if bad or not rows:
            raise Failed("%s: %d of %d controls lack a name or description: %s" % (name, len(bad), len(rows), bad[:4]))
        return len([r for r in rows if not r["off"]])
    nodes = page.call("Accessibility.getFullAXTree")["nodes"]
    seen, bad = 0, []
    for n in nodes:
        role = n.get("role", {}).get("value", "")
        props = {p["name"]: p["value"].get("value") for p in n.get("properties", [])}
        # The page itself, and the choices inside a menu, are not controls of their own.
        if n.get("ignored") or not props.get("focusable") or role in ("RootWebArea", "option", "MenuListOption", "menuitem"):
            continue
        seen += 1
        if not n.get("name", {}).get("value", "").strip() or not n.get("description", {}).get("value", "").strip():
            bad.append("%s %r %r" % (role, n.get("name", {}).get("value"), n.get("description", {}).get("value")))
    if bad or not seen:
        raise Failed("%s: %d of %d focusable nodes lack a name or description: %s" % (name, len(bad), seen, bad[:4]))
    # A button that is off has its reason too, whether or not it takes the focus.
    for n in nodes:
        props = {p["name"]: p["value"].get("value") for p in n.get("properties", [])}
        if props.get("disabled") and not n.get("ignored") and not n.get("description", {}).get("value"):
            raise Failed("%s: a disabled %r says no reason" % (name, n.get("name", {}).get("value")))
    return seen


def walk(page, name):
    """Tab from the top: each control once, in order, seen, and out at the end."""
    marks = page.run(MARK)
    top(page)
    order, missed = [], []
    for _ in range(len(marks) + 1):
        key(page, "Tab")
        at = page.run(SEEN)
        # Firefox and WebKit draw the focus and scroll to it a moment later.
        end = time.monotonic() + 1
        while at and not (at["outline"] and at["on"]) and time.monotonic() < end:
            time.sleep(0.02)
            at = page.run(SEEN)
        if at is None:
            break
        if order and at["n"] == 0:
            break
        if at["n"] < 0:
            raise Failed("%s: Tab reaches %s" % (name, at["said"]))
        if at["outline"] and not at["on"] and hasattr(page, "act") and not missed:
            # Firefox 153 now and then does not scroll to the focus: 4 of 1,368 stops with every part open, none of 3,192 without.
            missed.append(at["n"])
            print("  NOTE %s: Firefox did not scroll to stop %d" % (name, at["n"]), flush=True)
        elif not at["outline"] or not at["on"]:
            raise Failed("%s: the focus cannot be seen (outline %s, on screen %s, %s) on %s" % (name, at["outline"], at["on"], page.run("(()=>{const r=document.activeElement.getBoundingClientRect();return [r.left,r.top,r.right,r.bottom,innerWidth,innerHeight,scrollY].map(Math.round).join(' ')})()"), at["said"]))
        order.append(at["n"])
    else:
        raise Failed("%s: Tab does not leave the page after %d stops" % (name, len(order)))
    if hasattr(page, "ask"):
        # WebKit never stops at a color field, whatever its tabindex: a limit of the engine, tried apart from FreeMix.
        colors = [i for i, m in enumerate(marks) if page.run("document.querySelector('[data-n=\"%d\"]').type" % i) == "color"]
        if [i for i in colors if i not in order]:
            print("  NOTE %s: WebKit's Tab passes over %d color field(s)" % (name, len(colors)), flush=True)
        order = sorted(set(order) | set(colors)) if order == sorted(order) else order
    if order != list(range(len(marks))):
        lost = [marks[i] for i in range(len(marks)) if i not in order]
        raise Failed("%s: Tab went %s for %d controls; missed %s" % (name, order[:40], len(marks), lost[:5]))
    back(page)
    return len(order)


def help_keys(page, name):
    """`?` opens the help from a control, Escape closes it, and the focus is back."""
    if not page.run("!!document.querySelector('script')"):
        raise Failed("%s: no script" % name)
    top(page)
    # From a control in the middle that is no field.
    page.run("(()=>{const a=[...document.querySelectorAll('a[href],button,summary')].filter(e=>!e.disabled&&e.checkVisibility()&&!e.closest('#help'));a[Math.floor(a.length/2)].focus()})()")
    was = page.run("(()=>{const e=document.activeElement;window.fmWas=e;return e.outerHTML.slice(0,120)})()")
    key(page, "?", 8)
    wait(name + ": ? opens the help", 5, lambda: page.run("document.getElementById('help').open"))
    inside = page.run("document.getElementById('help').contains(document.activeElement)")
    listed = page.run("[...document.querySelectorAll('#help kbd')].map(k=>k.textContent)")
    held = page.run("[...document.querySelectorAll('[aria-keyshortcuts]')].filter(e=>!e.closest('#help')).map(e=>e.getAttribute('aria-keyshortcuts').toUpperCase())")
    if not inside or sorted(listed) != sorted(held + ["ESC"] if "ESC" in listed else held + ["Esc"]):
        raise Failed("%s: help has the focus %s, lists %s, the page has %s; opened from %s, focus on %s" % (name, inside, listed, held, was, page.run(SEEN)))
    # Everything in the open help is reached and explained as well.
    tree(page, name + " help")
    for _ in range(3):
        key(page, "Tab")
        if not page.run("document.activeElement===document.body||document.getElementById('help').contains(document.activeElement)"):
            raise Failed("%s: Tab leaves the open help" % name)
    key(page, "Escape")
    wait(name + ": Escape closes the help", 5, lambda: not page.run("document.getElementById('help').open"))
    if not page.run("document.activeElement===window.fmWas"):
        raise Failed("%s: the focus was on %s and is now on %s" % (name, was, page.run(SEEN)))
    return listed


def look(page, name, url, settle=None):
    page.open(url)
    if settle:
        wait(name + " settles", 10, lambda: page.safe(settle))
    # An open part shows all that the page has.
    page.run("document.querySelectorAll('details').forEach(d=>{d.open=true})")
    count = tree(page, name)
    stops = walk(page, name)
    listed = help_keys(page, name)
    CHECKS[0] += 3
    print("PASS page %s: %d focusable nodes named and described, %d tab stops in order, keys %s" % (name, count, stops, " ".join(listed)), flush=True)


def posts(page):
    if not hasattr(page, "requests"):
        return 0  # WebDriver does not tell; the show's own revision does.
    return len([1 for _, method, _ in page.requests if method == "POST"])


def focus(page, css):
    page.run("document.querySelector(%s).focus()" % json.dumps(css))


def arrive(page, name, look_for, seconds=8):
    wait(name, seconds, lambda: page.safe("document.readyState==='complete'&&!!(%s)" % look_for))


def shown(probe, page, name, look_for, home):
    """The page shows what a command did. The daemon may answer first and act then ("Refresh to see its result")."""
    if probe.kind != "daemon":
        return arrive(page, name, look_for)
    try:
        # A reload before the answer would take the command back.
        return arrive(page, name, look_for, 3)
    except Failed:
        page.open(home)
    arrive(page, name + ", after a refresh", look_for)


def run(browser, held):
    probe = server()
    held.append(lambda: probe.stop())
    base = probe.url
    if probe.kind == "daemon":
        # The probe has two events; here the first input makes them.
        probe.cli("remote", "127.0.0.1:%d" % probe.control, "replay", "set", "--sources", "1")

        def replay(*words):
            return probe.cli("remote", "127.0.0.1:%d" % probe.control, "replay", *words)

        def there(n):
            return len(json.loads(replay("status", "--json")).get("events") or []) >= n

        def order():
            try:
                return replay("capture-last", "5")
            except Failed as why:
                # On a slow disk the answer can be "outcome unknown; inspect status": the event may still come, and another order would
                # make a second one. Any other refusal means that five seconds are not recorded yet.
                return "outcome unknown" in str(why) or "outcome is unknown" in str(why)
        for n in (1, 2):
            wait("the order for replay event %d" % n, 30, order, 0.5)
            wait("replay has event %d" % n, 30, lambda: there(n), 0.5)
    # A wide window, where the pages show everything at once.
    def desk(role=None):
        page = browser.page(browser.context(), 1280, 900, False)
        if chromium(page):
            page.call("Accessibility.enable")
        if role:
            probe.enter(page, base + "/operator?lang=en", role)
        return page

    print("every page")
    live = "document.getElementById('tally').dataset.link==='live'"
    door = desk()
    look(door, "sign-in and pairing (en)", base + "/operator?lang=en")
    look(door, "sign-in and pairing (es)", base + "/pair?lang=es")
    operator = desk("operator")
    title = "/titles?input=%d&" % probe.title
    for path, settle in (("/operator?", None), ("/inputs?", None), ("/status?", None), ("/whoami?", None), ("/tally?", live), ("/tally/1?", live), ("/tally?plain=1&live=0&", None),
                         ("/replay?", None), ("/titles?", None), (title, None), ("/mixer?", None), ("/mixer/buses?", None)):
        look(operator, "operator %s" % path.rstrip("?&"), base + path + "lang=en" + ("" if "plain" in path or "tally" in path else "&live=0"), settle)
    look(operator, "operator /operator (es)", base + "/operator?lang=es&live=0")
    graphics = desk("graphics")
    for path in ("/inputs?", title):
        look(graphics, "graphics %s" % path.rstrip("?&"), base + path + "lang=en&live=0", "!document.getElementById('preview')||!document.getElementById('preview').hidden")
    viewer = desk("viewer")
    look(viewer, "viewer /operator", base + "/operator?lang=en&live=0")
    off = viewer.run("[...document.querySelectorAll('[aria-disabled=true]')].length")
    before, still = posts(viewer), probe.ask("state")["revision"]
    focus(viewer, "[aria-disabled=true]")
    key(viewer, "Enter")
    key(viewer, "c")
    time.sleep(0.3)
    check("a viewer reaches the reason of %d buttons, and pressing one sends nothing" % off, off > 4 and posts(viewer) == before and probe.ask("state")["revision"] == still)

    print("a light that changes under the focus")
    probe.ask("cut 2")
    operator.open(base + "/tally?lang=en")
    wait("the lights are live", 10, lambda: operator.safe(live))
    focus(operator, "#lights a[href^='/tally/1']")
    operator.run("window.fmCard=document.activeElement")
    probe.ask("cut 1")
    wait("the light changes", 5, lambda: operator.run("document.querySelector(\"#lights a[href^='/tally/1']\").className") == "tally program")
    check("a card keeps the keyboard's place when its light changes", operator.run("document.activeElement!==window.fmCard&&(document.activeElement.getAttribute('href')||'').startsWith('/tally/1')"))

    operator.open(base + "/tally/3?lang=en")
    wait("the light is live", 10, lambda: operator.safe(live))
    key(operator, "p")
    wait("P previews the input of a tally page", 5, lambda: probe.ask("state")["preview"] == 3)
    key(operator, "c")
    time.sleep(0.3)
    check("on a tally page P previews at once and C asks first", probe.ask("state")["program"] == 1)
    key(operator, "c")
    wait("C again cuts", 5, lambda: probe.ask("state")["program"] == 3)

    print("keys on the operator page")
    page = operator
    home = base + "/operator?lang=en&live=0"
    probe.ask("cut 2")
    probe.ask("cut 1")
    probe.ask("preview 2")
    page.open(home)
    key(page, "c")
    wait("C cuts", 5, lambda: probe.ask("state")["program"] == 2)
    arrive(page, "the page after the cut", "document.querySelector('.note[role=status]')")
    key(page, "3")
    wait("3 previews the third input", 5, lambda: probe.ask("state")["preview"] == 3)
    arrive(page, "the page after the preview", "location.hash==='#input-3'")
    check("C cuts once and 3 previews, without a question", probe.ask("state")["program"] == 2)

    page.open(home)
    was, sent = probe.ask("state"), posts(page)
    focus(page, "input[name=ms]")
    for one in ("c", "b", "1", "?"):
        key(page, one, 8 if one == "?" else 0)
    time.sleep(0.4)
    check("keys do nothing while typing in a field", probe.ask("state") == was and posts(page) == sent and not page.run("document.getElementById('help').open"),
          "the field holds %r" % page.run("document.querySelector('input[name=ms]').value"))
    focus(page, "select[name=input]")
    key(page, "c")
    top(page)
    # Control, Meta and Shift. Alt with a key is the browser's own access key.
    for modifier in (2, 4, 8):
        key(page, "C" if modifier == 8 else "c", modifier)
    key(page, "?", 8)
    wait("the help is open", 5, lambda: page.run("document.getElementById('help').open"))
    key(page, "c")
    time.sleep(0.4)
    check("nor in a menu, with a modifier, or under the open help", probe.ask("state") == was and posts(page) == sent)
    focus(page, "#help-keys")
    key(page, "Space")
    check("the help turns single keys off", page.run("document.getElementById('help-keys').getAttribute('aria-pressed')") == "false")
    key(page, "Escape")
    page.open(home)
    top(page)
    key(page, "c")
    time.sleep(0.4)
    check("they stay off on the next page", probe.ask("state") == was and posts(page) == sent)
    focus(page, "#help-link")
    key(page, "Enter")
    wait("Enter on the link opens the help", 5, lambda: page.run("document.getElementById('help').open"))
    focus(page, "#help-keys")
    key(page, "Enter")
    focus(page, "#help-close")
    key(page, "Enter")
    wait("Close closes it", 5, lambda: not page.run("document.getElementById('help').open"))
    check("they can be turned on again, and the link has the focus back", page.run("document.activeElement.id") == "help-link")

    print("Enter, Space and the skip link")
    page.open(home)
    top(page)
    key(page, "Tab")
    key(page, "Enter")
    wait("the skip link jumps", 5, lambda: page.run("location.hash") == "#main")
    key(page, "Tab")
    check("the skip link leads past the menu", page.run("document.getElementById('main').contains(document.activeElement)"), page.run("document.activeElement.textContent"))
    for name, number in (("Enter", 1), ("Space", 4)):
        focus(page, "#input-%d button[value=preview]" % number)
        key(page, name)
        wait("%s presses a button" % name, 5, lambda: probe.ask("state")["preview"] == number)
        arrive(page, "the page after it", "location.hash==='#input-%d'" % number)
        top(page)
    check("Enter and Space press the focused button", True)

    print("questions")
    was = probe.ask("state")
    key(page, "b")
    arrive(page, "the question", "document.getElementById('confirm')")
    check("B asks before black and nothing changed", probe.ask("state") == was and page.run("document.activeElement.id") == "confirm", page.run("document.getElementById('confirm-title').textContent"))
    tree(page, "question")
    walk(page, "question")
    focus(page, "#confirm a")
    key(page, "Enter")
    arrive(page, "back on the page", "!document.getElementById('confirm')&&document.querySelector('button[value=black]')")
    check("Cancel leads back and changes nothing", probe.ask("state") == was)
    key(page, "b")
    arrive(page, "the question again", "document.getElementById('confirm')")
    key(page, "Tab")
    key(page, "Enter")
    shown(probe, page, "black", "!!document.querySelector('button[value=restore]')", home)
    check("Tab and Enter confirm it, once", probe.ask("state")["revision"] == was["revision"] + 1)
    key(page, "b")
    shown(probe, page, "the picture is back", "!!document.querySelector('button[value=black]')", home)
    check("B brings the picture back at once", probe.ask("state")["revision"] == was["revision"] + 2)
    page.open(base + "/replay?lang=en&live=0#event-2")
    rows = page.run("document.querySelectorAll('[id^=event-]').length")
    page.run("document.querySelectorAll('details').forEach(d=>{d.open=true})")
    focus(page, "#event-2 button[value=replay-event-delete]")
    key(page, "Enter")
    arrive(page, "the question about the event", "document.getElementById('confirm')")
    page.open(base + "/replay?lang=en&live=0")
    check("deleting an event only asks at first", page.run("document.querySelectorAll('[id^=event-]').length") == rows)
    page.run("document.querySelectorAll('details').forEach(d=>{d.open=true})")
    focus(page, "#event-2 button[value=replay-event-delete]")
    key(page, "Enter")
    arrive(page, "the question about the event", "document.getElementById('confirm')")
    key(page, "Tab")
    key(page, "Enter")
    if probe.kind == "daemon":
        # The daemon only says that the command is on its way.
        arrive(page, "the answer", "!document.getElementById('confirm')&&location.search.includes('done=1')")

        def fresh():
            page.open(base + "/replay?lang=en&live=0")
            return page.safe("!document.getElementById('event-2')")
        wait("the event is gone", 8, fresh, 0.2)
    try:
        arrive(page, "the list without it", "!document.getElementById('confirm')&&!document.getElementById('event-2')")
    except Failed as why:
        raise Failed("%s; it shows %r" % (why, page.safe("location.href+' '+document.querySelector('main').innerText.slice(0,600)")))
    check("and deletes it once confirmed", page.run("document.querySelectorAll('[id^=event-]').length") == rows - 1)

    print("a page that reloads itself, and one without scripts")
    page.open(base + "/operator?lang=en&live=1")
    key(page, "?", 8)
    arrive(page, "the help on a still page", "document.getElementById('help').open&&!document.querySelector('meta[http-equiv=refresh]')")
    wait("the open help has the focus", 5, lambda: page.run("document.getElementById('help').contains(document.activeElement)"))
    key(page, "Escape")
    wait("closed", 5, lambda: not page.run("document.getElementById('help').open"))
    check("the help of a live page opens on a still one", page.run("document.activeElement.id") == "help-link")
    for one in (door, operator, graphics, viewer):
        if hasattr(one, "requests"):
            one.clean("scripted pages")
        else:
            check("scripted pages: no script error or policy violation", not [n for n in one.seen if "fault" in n or "csp" in n])
    if not chromium(page):
        print("  not judged here: pages without scripts", flush=True)
        return "18 pages, keys, questions and help"
    page.call("Emulation.setScriptExecutionDisabled", {"value": True})
    page.open(home)
    # Runtime.evaluate still works for this script; the page's own do not run.
    look_at = "getComputedStyle(document.getElementById('help')).display"
    hidden = page.run(look_at)
    focus(page, "#help-link")
    key(page, "Enter")
    wait("the help opens without scripts", 5, lambda: page.run(look_at) == "block")
    key(page, "Tab")
    inside = page.run("document.activeElement.id")
    key(page, "Enter")
    wait("and closes", 5, lambda: page.run(look_at) == "none")
    check("without scripts the help opens and closes by its links", hidden == "none" and inside == "help-close" and page.run("document.activeElement.id") == "help-link")
    was = probe.ask("state")
    focus(page, "button[value=black]")
    key(page, "Enter")
    arrive(page, "the question without scripts", "document.getElementById('confirm')")
    good = probe.ask("state") == was
    focus(page, "#confirm button")
    key(page, "Enter")
    shown(probe, page, "black without scripts", "!!document.querySelector('button[value=restore]')", home)
    check("without scripts a question still guards black", good and probe.ask("state")["revision"] == was["revision"] + 1)
    page.press("button[value=restore]")
    shown(probe, page, "restored", "!!document.querySelector('button[value=black]')", home)
    return "18 pages, keys, questions and help"


if __name__ == "__main__":
    os.makedirs(os.path.join(WORK, "exports"), exist_ok=True)
    story(run)
