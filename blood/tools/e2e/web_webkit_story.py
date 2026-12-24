"""Pairing, tally, title preview, Cut and revocation in WebKitGTK, against the real daemon over HTTPS."""
import os, statistics, time
import web_cdp
from web_cdp import CHECKS, Failed, check, server, wait
from web_tally_chromium import BACKOFF, SILENCE, expect, fits, is_kind
from web_title_preview_chromium import FIELD, PIXELS, drawn, write
from web_daemon import NAME
from web_webkit import WebKit, trust


def run(held):
    probe = server()
    held.append(probe.stop)
    trust(probe.ca, NAME)
    page = WebKit()
    held.append(page.close)
    print("browser %s" % page.version, flush=True)

    print("pairing and the light")
    page.open(probe.url + "/tally/1?lang=en#pair=" + probe.ask("pair viewer")["code"])
    wait("signed in", 10, lambda: page.safe("!!document.getElementById('tally')"))
    page.watch()
    expect(page, "program", "a paired WebKit shows Program red", 5)
    print("  info secure context: %s, wake lock: %s, full screen: %s" % tuple(page.run(
        "[isSecureContext,'wakeLock' in navigator,!!document.getElementById('tally').requestFullscreen]")))
    cookies = page.cookies()
    check("its cookies are Secure, HttpOnly and SameSite=Strict", sorted(c["name"] for c in cookies) == ["__Host-freemix", "__Host-freemix-device"]
          and all(c["secure"] and c["httpOnly"] and c["sameSite"] == "Strict" for c in cookies) and page.run("document.cookie") == "")
    fits(page, "narrow window")
    probe.ask("cut 2")
    probe.ask("preview 1")
    expect(page, "preview", "Preview is green")
    probe.ask("preview 3")
    expect(page, "idle", "neither is off")
    probe.ask("rename 1 Jib <left>")
    wait("the new name", 3, lambda: page.run("document.querySelector('.tally span').textContent").endswith("Jib <left>"))
    check("a rename shows", True)
    took = []
    for n in range(40):
        first = len(page.seen)
        at = probe.ask("cut %d" % (1 if n % 2 == 0 else 2))["at_us"]
        when, _ = wait("cut %d" % n, 3, lambda: next((s["at"] for s in page.seen[first:] if s.get("cards") and (s["cards"][0]["kind"] == "program") == (n % 2 == 0)), None))
        took.append((when - at) / 1000)
    numbers = "cut to DOM change: median %.1f ms, worst %.1f ms of %d" % (statistics.median(took), max(took), len(took))
    check("every cut shows", max(took) < 500, numbers)

    print("full screen")
    probe.ask("cut 1")
    page.press("#lights")
    wait("the full window", 3, lambda: page.run("document.getElementById('tally').classList.contains('full')"))
    check("a tap fills the window", True, "document.fullscreenElement is %s" % ("set" if page.run("!!document.fullscreenElement") else "not set"))
    page.press("#lights")
    wait("the window again", 3, lambda: page.run("!document.getElementById('tally').classList.contains('full')"))

    print("the title preview")
    url = probe.url + "/titles?input=%d&lang=en" % probe.title
    page.open(url + "#pair=" + probe.ask("pair graphics")["code"])
    page.signed_in()
    page.open(url)
    try:
        wait("the editor", 10, lambda: page.safe("!!document.getElementById('preview')"))
    except Failed as why:
        raise Failed("%s; it shows %s" % (why, page.run("[location.href,document.querySelector('main').innerText.slice(0,400)]")))
    before = probe.ask("state")["revision"]
    write(page, "Maria")
    first, took = drawn(page, None, "a picture")
    check("a picture of the draft decodes", (first["width"], first["height"]) == (640, 360) and first["colors"] > 2, "%d colors, %.2f s" % (first["colors"], took))
    write(page, "Mario")
    second, _ = drawn(page, first["src"], "the next picture")
    check("other text gives another picture and the show is unchanged", second["hash"] != first["hash"] and probe.ask("state")["revision"] == before)

    print("the operator")
    probe.ask("cut 1")
    probe.ask("preview 2")
    page.open(probe.url + "/operator?lang=en#pair=" + probe.ask("pair operator")["code"])
    wait("the operator page", 10, lambda: page.safe("!!document.querySelector('button[value=cut]')"))
    page.press("button[value=cut]")
    wait("the cut", 5, lambda: probe.ask("state")["program"] == 2)
    check("Cut on the page cuts the show", True)
    page.open(probe.url + "/whoami?lang=en")
    page.press("form[action^='/logout'] button")
    wait("signed out", 5, lambda: page.safe("!!document.querySelector('form#pair')"))
    probe.ask("cut 1")
    page.open(probe.url + "/tally/1?lang=en#pair=" + probe.ask("pair viewer")["code"])
    page.signed_in()
    page.watch()

    print("a stall, a crash, a revocation")
    expect(page, "program", "red before the stall")
    probe.send("stall 8000")
    at = time.monotonic()
    wait("unknown", SILENCE + 1.5, lambda: is_kind(page, "lost"))
    check("a stalled daemon turns the light unknown", True, "%.2f s" % (time.monotonic() - at))
    probe.answer()
    at = time.monotonic()
    wait("red again", BACKOFF, lambda: is_kind(page, "program"))
    check("and it comes back by itself", True, "%.2f s" % (time.monotonic() - at))
    probe.kill()
    wait("unknown", SILENCE + 1.5, lambda: is_kind(page, "lost"))
    time.sleep(2)
    probe.start()
    wait("red after the restart", BACKOFF + 3, lambda: is_kind(page, "program"))
    check("a restarted daemon is found again", True)
    probe.ask("revoke")
    wait("the sign-in form", 5, lambda: page.run("!!document.querySelector('form#pair')&&!document.querySelector('.tally')"))
    check("a revoked device is cut off and asked to pair", True)
    check("no script error", not [s for s in page.seen if "fault" in s or "csp" in s])
    return page.version, numbers


if __name__ == "__main__":
    held, code = [], 1
    try:
        version, line = run(held)
        print("PASS web_webkit_story: %d checks, %s, %s" % (CHECKS[0], version, line))
        code = 0
    except Failed as why:
        print("FAIL %s" % why)
    finally:
        for end in reversed(held):
            end()
    raise SystemExit(code)
