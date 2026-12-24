"""Real Chromium guests in the real daemon: from the invitation to Program and back. See rtc_daemon.sh."""
from rtc_lib import *

RED_BLUE, GREEN_PURPLE = ("R", "B"), ("G", "RB")
LOW, HIGH = 620, 1130


def rule(n, on, event, shortcut):
    return {"id": n, "input": on, "event": event, "shortcut": shortcut}


def devices():
    out = []
    for name, left, right, tone in (("ana", "red", "blue", LOW), ("bo", "lime", "magenta", HIGH)):
        paths = "%s/%s.y4m" % (WORK, name), "%s/%s.wav" % (WORK, name)
        if not os.path.exists(paths[1]):
            camera(paths[0], left, right)
            voice(paths[1], tone)
        out.append(paths)
    return out


def on_program(studio, number, name, seconds=8):
    took = wait(name, seconds, lambda: studio.program() == number, 0.1)[1]
    check(name, True, "input %d after %.1f s" % (number, took))


def show(held):
    """Two guests: triggers, picture and sound both ways, mute, camera, removal."""
    (ana_eyes, ana_mouth), (bo_eyes, bo_mouth) = devices()
    studio = Studio("show", [5, 6], [rule(1, 5, "CallConnected", 8), rule(2, 5, "SpeakerStarted", 8), rule(3, 6, "SpeakerStarted", 8), rule(4, 5, "CallDisconnected", 9)])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    asked = time.monotonic()
    studio.cli("record", "start", "--wait")
    began = time.monotonic()
    now = lambda: time.monotonic() - began
    first = Chromium("ana", studio.ca, ana_eyes, ana_mouth)
    held.append(first.close)
    second = Chromium("bo", studio.ca, bo_eyes, bo_mouth)
    held.append(second.close)
    print("browser %s" % first.version, flush=True)
    check("the show starts on another input", studio.program() == 1)

    ana = Guest(studio, first, "Ana")
    ana.enter(5, share=("cam",))
    on_program(studio, 5, "a connected guest fires CallConnected and is taken")
    wait("Ana is over WebRTC", 10, lambda: ana.look()["state"] == "connected", 0.2)
    bo = Guest(studio, second, "Bo")
    bo.enter(6)
    on_program(studio, 6, "the guest who speaks fires SpeakerStarted and is taken")
    time.sleep(1)
    speaks_bo = now()
    time.sleep(5)
    speaks_bo = speaks_bo, now()
    back = ana.look()
    check("Ana sees Program, with Bo in it", back["shown"] and (reds(back["left"]), reds(back["right"])) == GREEN_PURPLE, "%s %s" % (back.get("left"), back.get("right")))

    bo.share("mic", False)
    ana.share("mic")
    on_program(studio, 5, "when Ana speaks instead, the picture follows")
    time.sleep(1)
    heard = bo.look()
    speaks_ana = now()
    time.sleep(5)
    speaks_ana = speaks_ana, now()
    later = bo.look()
    check("Bo hears and sees the show", later["in_audio"]["energy"] - heard["in_audio"]["energy"] > 0.02 and later["in_video"]["frames"] - heard["in_video"]["frames"] > 25
          and (reds(later["left"]), reds(later["right"])) == RED_BLUE, "energy %.3f, %d pictures in 5 s" % (later["in_audio"]["energy"] - heard["in_audio"]["energy"], later["in_video"]["frames"] - heard["in_video"]["frames"]))

    studio.cli("guest", "mic", ana.id, "off")
    time.sleep(1)
    muted = now()
    time.sleep(4)
    muted = muted, now()
    mute_seen = ana.look()
    studio.cli("guest", "mic", ana.id, "on")
    time.sleep(2)
    again = now()
    time.sleep(3)
    again = again, now()
    studio.cli("guest", "camera", ana.id, "off")
    time.sleep(4)
    blind = now()
    time.sleep(4)
    blind = blind, now()
    check("the page says that it no longer sends the camera", "microphone." in ana.look()["note"] and "microphone, camera" in mute_seen["note"] or "Sending: camera." in mute_seen["note"], mute_seen["note"])

    studio.cli("guest", "remove", ana.id)
    on_program(studio, 1, "a removed guest fires CallDisconnected", 14)
    gone = ana.look()
    check("the removed guest is told and sends nothing", gone["state"] in ("closed", "none") and studio.person(ana.id) is None, "%s | %s" % (gone["status"], gone["note"]))
    studio.cli("record", "stop", "--wait")
    time.sleep(1)
    line = bo.look()
    check("Bo stays", line["state"] == "connected")
    ana.page.clean("Ana's page", faults=True)
    bo.page.clean("Bo's page", faults=True)
    held.remove(studio.stop)
    studio.stop()

    # The file began somewhere between the request and its answer, so a time here is up to that much later in it.
    take = Take(studio.record, early=began - asked)
    print("  info the recording may be up to %.2f s ahead of the clock here" % take.early, flush=True)
    check("the recording has the whole show", take.seconds > blind[1] - 2, "%.1f s" % take.seconds)
    print("  info " + take.story(), flush=True)
    share, colours = take.colours(*speaks_bo)
    check("Bo's camera is in Program", colours == GREEN_PURPLE and share > 0.95, "%s %.2f" % (colours, share))
    moves = take.changes(*speaks_bo) / (speaks_bo[1] - speaks_bo[0] - take.early)
    check("and moves", moves > 8, "%.1f new pictures/s" % moves)
    b_high, b_low = take.tone(*speaks_bo, HIGH), take.tone(*speaks_bo, LOW)
    check("Bo's voice is in Program, and nobody else's", b_high > 0.05 and b_low < b_high / 20, "%.3f against %.4f" % (b_high, b_low))
    share, colours = take.colours(*speaks_ana)
    check("Ana's camera is in Program", colours == RED_BLUE and share > 0.95, "%s %.2f" % (colours, share))
    a_low, a_high = take.tone(*speaks_ana, LOW), take.tone(*speaks_ana, HIGH)
    check("Ana's voice is in Program, and nobody else's", a_low > 0.05 and a_high < a_low / 20, "%.3f against %.4f" % (a_low, a_high))
    check("a mute by the producer silences it", take.tone(*muted, LOW) < 0.001, "%.5f" % take.tone(*muted, LOW))
    check("and ends", take.tone(*again, LOW) > 0.05, "%.3f" % take.tone(*again, LOW))
    share, colours = take.colours(*blind)
    check("a camera switched off by the producer leaves Program", colours != RED_BLUE, "%s %.2f" % (colours, share))
    return "two guests"


SLIDES = "<title>SLIDES</title><style>body{margin:0;display:flex;height:100vh}div{flex:1}i{position:fixed;left:0;right:0;top:45%;height:9%;background:#fff;animation:a 1s infinite alternate}" \
         "@keyframes a{to{top:55%}}</style><div style='background:#ff0'></div><div style='background:#0ff'></div><i></i>"


def screen(held):
    """A guest's screen: asked for by the producer, chosen by the guest, on an input of its own."""
    (eyes, mouth), _ = devices()
    studio = Studio("screen", [5, 6, 7], [])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    asked = time.monotonic()
    studio.cli("record", "start", "--wait")
    began = time.monotonic()
    now = lambda: time.monotonic() - began
    browser = Chromium("ana", studio.ca, eyes, mouth, shows="SLIDES")
    held.append(browser.close)
    print("browser %s" % browser.version, flush=True)
    ana = Guest(studio, browser, "Ana")
    slides = Page(browser, ana.context, 1280, 720, False)
    slides.call("Page.setDocumentContent", {"frameId": slides.call("Page.getFrameTree")["frameTree"]["frame"]["id"], "html": SLIDES})
    ana.page.call("Page.bringToFront")
    ana.enter(5)
    wait("Ana is over WebRTC", 10, lambda: ana.look()["state"] == "connected", 0.2)
    time.sleep(1)
    check("without permission the page offers no screen", ana.look()["offer"] is False)
    try:
        ana.grant("mic,camera,chat,screen=1")
        check("a screen for an input that was not granted at launch is refused", False)
    except Failed as why:
        check("a screen for an input that was not granted at launch is refused", "freemix-cli" in str(why), str(why)[-90:])
    ana.grant("mic,camera,chat,screen=6")
    wait("the page offers it", 5, lambda: ana.look()["offer"], 0.1)
    time.sleep(1)
    check("the permission alone sends nothing", "screen" not in ana.look()["note"] and "out_video2" not in {k for k, v in ana.look().items() if isinstance(v, dict) and v.get("packets")})

    def seen(name, number, seconds=3):
        """Input `number` on Program for some seconds."""
        studio.cli("cut", number)
        time.sleep(1.5)
        since = now()
        time.sleep(seconds)
        spans.append((name, since, now()))
    spans = []
    ana.page.press("#screenshare")
    wait("the screen is sent", 10, lambda: "screen" in ana.look()["note"], 0.1)
    time.sleep(2)
    seen("screen", 6)
    seen("camera", 5)
    # The producer moves it to another input: the guest is asked again.
    ana.grant("mic,camera,chat,screen=7")
    wait("another input ends the sharing", 5, lambda: "screen" not in ana.look()["note"], 0.1)
    seen("moved, not chosen again", 7)
    ana.page.press("#screenshare")
    wait("the screen is sent again", 10, lambda: "screen" in ana.look()["note"], 0.1)
    time.sleep(2)
    seen("screen again", 7)
    seen("left behind", 6)
    studio.cli("cut", 7)
    time.sleep(1.5)
    ana.page.press("#screenshare")
    stopped = now()
    time.sleep(1.5)
    spans.append(("stopped by the guest", now(), now() + 3))
    time.sleep(3)
    check("the page says so", "screen" not in ana.look()["note"] and "camera" in ana.look()["note"], ana.look()["note"])
    ana.grant("mic,camera,chat,screen=5")
    time.sleep(1)
    ana.page.press("#screenshare")
    wait("the screen is sent once more", 10, lambda: "screen" in ana.look()["note"], 0.1)
    time.sleep(2)
    seen("over the camera", 5)
    ana.grant("mic,camera,chat")
    wait("the producer ends it", 5, lambda: ana.look()["offer"] is False, 0.1)
    seen("camera is back", 5)
    studio.cli("record", "stop", "--wait")
    time.sleep(1)
    ana.page.clean("Ana's page", faults=True)
    held.remove(studio.stop)
    studio.stop()
    take = Take(studio.record, early=began - asked)
    slide, face, empty = ("RG", "GB"), RED_BLUE, take.colours(*next(s[1:] for s in spans if s[0].startswith("moved")))[1]
    print("  info an empty input looks like %s" % (empty,), flush=True)
    check("an input without a guest shows neither", empty not in (slide, face))
    for name, since, until in spans:
        share, colours = take.colours(since, until)
        want = {"screen": slide, "screen again": slide, "over the camera": slide, "camera": face, "camera is back": face}.get(name, empty)
        check("on Program: " + name, colours == want and share > 0.95, "%s %.2f" % (colours, share))
    return "one screen on three inputs"


def crowd(held):
    """Eight at once. The cost of each, from what the daemon and its FFmpegs use."""
    (eyes, mouth), _ = devices()
    count = int(os.environ.get("FM_RTC_GUESTS", "8"))
    inputs = list(range(11, 11 + count))
    studio = Studio("crowd", inputs)
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    browser = Chromium("crowd", studio.ca, eyes, mouth)
    held.append(browser.close)
    print("browser %s" % browser.version, flush=True)

    def cost(seconds=10):
        before = studio.tree()
        time.sleep(seconds)
        after = studio.tree()
        own = after[studio.child.pid][1] - before[studio.child.pid][1]
        below = sum(row[1] - before.get(pid, (0, 0))[1] for pid, row in after.items() if pid != studio.child.pid)
        return 100 * own / seconds, 100 * below / seconds, after[studio.child.pid][2], sum(r[2] for p, r in after.items() if p != studio.child.pid), len(after) - 1

    idle = cost()
    print("  info without guests: daemon %.0f%%, children %.0f%% of one CPU, %d MiB" % idle[:3], flush=True)
    guests, rows = [], []
    for n, number in enumerate(inputs):
        one = Guest(studio, browser, "Guest %d" % (n + 1))
        one.enter(number)
        wait("over WebRTC", 10, lambda: one.look()["state"] == "connected", 0.2)
        guests.append(one)
        if n + 1 in (1, 2, 4, 8):
            time.sleep(3)
            now = cost()
            rows.append((n + 1, now))
            print("  info %d guest(s): daemon %.0f%%, FFmpeg %.0f%% of one CPU in %d processes, %d + %d MiB" % (n + 1, now[0], now[1], now[4], now[2], now[3]), flush=True)
    a, start = [g.look() for g in guests], time.monotonic()
    time.sleep(20)
    b, seconds = [g.look() for g in guests], time.monotonic() - start
    check("every guest is connected and in the show", len(studio.people()) == count and all(x["state"] == "connected" for x in b), count)
    back = [(y["in_video"]["frames"] - x["in_video"]["frames"]) / seconds for x, y in zip(a, b)]
    sent = [(y["out_video"]["frames"] - x["out_video"]["frames"]) / seconds for x, y in zip(a, b)]
    lost = sum(y["in_" + k]["lost"] - x["in_" + k]["lost"] for x, y in zip(a, b) for k in ("audio", "video"))
    dropped = sum(y["in_video"]["dropped"] - x["in_video"]["dropped"] for x, y in zip(a, b))
    heard = [y["in_audio"]["packets"] - x["in_audio"]["packets"] for x, y in zip(a, b)]
    check("every guest gets the return", min(back) > 6 and min(heard) > 45 * seconds, "%.1f to %.1f pictures/s of 8, %d packets lost, %d pictures dropped" % (min(back), max(back), lost, dropped))
    check("every camera is sent", min(sent) > 10, "%.1f to %.1f pictures/s" % (min(sent), max(sent)))
    lines = {row["guest"]["slot"]: row for row in guests[0].lines()}
    check("every voice has its input", len(lines) == count)
    each = [(now[0] - idle[0]) / n for n, now in rows], [(now[1] - idle[1]) / n for n, now in rows]
    print("  info CPU for each guest at %s: daemon %s, FFmpeg %s (%% of one CPU)" % ("/".join(str(n) for n, _ in rows), "/".join("%.1f" % x for x in each[0]), "/".join("%.1f" % x for x in each[1])), flush=True)
    held.remove(studio.stop)
    studio.stop()
    return "%d guests, daemon %.1f%% and FFmpeg %.1f%% of one CPU for each" % (count, each[0][-1], each[1][-1])


if __name__ == "__main__":
    held, name = [], sys.argv[1]
    code = 1
    try:
        line = {"show": show, "screen": screen, "crowd": crowd}[name](held)
        code = 0
    except Failed as why:
        print("FAIL %s: %s" % (name, why), flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS %s: %d checks, %s" % (name, web_cdp.CHECKS[0], line), flush=True)
    sys.exit(code)
