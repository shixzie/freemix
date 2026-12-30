"""Real Chromium guests in the real daemon: from the invitation to Program and back. See rtc_daemon.sh."""
import wave
from held_line import HeldLine, breaks, voices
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
    check("Ana sees Program, with Bo in it", back["shown"] and (reds(back["left"]), reds(back["right"])) == GREEN_PURPLE, "%s %s" % (back.get("left"), back.get("right")) if back["shown"] and sum(back["left"]) else ana.told())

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
    check("the page says that it no longer sends the camera", "microphone." in ana.look()["note"] and "microphone, camera" in mute_seen["note"] or "Sending: camera." in mute_seen["note"], ana.told())

    studio.cli("guest", "remove", ana.id)
    on_program(studio, 1, "a removed guest fires CallDisconnected", 14)
    # The page asks four times a second.
    gone, told = wait("the removed guest's page ends the call", 3, lambda: (lambda x: x if x["state"] in ("closed", "none") else None)(ana.look()), 0.05)
    print("  info the page of the removed guest had ended after %.1f s" % told, flush=True)
    check("the removed guest is told and sends nothing", gone["state"] in ("closed", "none") and studio.person(ana.id) is None, ana.told())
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


# From now on every request of the page to the lobby or the media host hangs until the page itself gives it up.
HANG = """globalThis.__hung=[];{const real=fetch;globalThis.fetch=(u,o={})=>{
  const path=new URL(u,location.origin).pathname;
  if(!path.startsWith('/v1/guest/'))return real(u,o);
  const one={path,body:o.body,kept:!!o.keepalive,from:performance.now(),to:null};__hung.push(one);
  return new Promise((_,no)=>{const s=o.signal,end=()=>{one.to=performance.now();no(s.reason);};
    if(s)if(s.aborted)end();else s.addEventListener('abort',end);});};}0"""
GOES_ON = "The studio page does not answer, but your call goes on."


def stuck(held):
    """The page's requests hang while the call goes on: the guest stays on air, is told so, and is off at once on Leave."""
    (eyes, mouth), _ = devices()
    studio = Studio("stuck", [5], [])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    asked = time.monotonic()
    studio.cli("record", "start", "--wait")
    began = time.monotonic()
    now = lambda: time.monotonic() - began
    browser = Chromium("ana", studio.ca, eyes, mouth)
    held.append(browser.close)
    print("browser %s" % browser.version, flush=True)
    ana = Guest(studio, browser, "Ana")
    ana.enter(5)
    wait("Ana is over WebRTC", 10, lambda: ana.look()["state"] == "connected", 0.2)
    studio.take(5)
    wait("she sends both", 10, lambda: "microphone, camera" in ana.look()["note"], 0.1)
    hung = lambda path: ana.page.run("__hung.filter(x=>x.path===%s).map(x=>[x.from,x.to])" % json.dumps(path))
    ana.page.run(HANG)
    since = time.monotonic()
    # The next poll waits 10 s for its answer.
    took = wait("the page says that the call goes on", 20, lambda: ana.look()["status"].startswith(GOES_ON), 0.1)[1]
    print("  info told after %.1f s" % took, flush=True)
    # Longer than the lobby waits for a silent page, 15 s.
    time.sleep(max(0, since + 22 - time.monotonic()))
    line, page = studio.person(ana.id), ana.look()
    check("22 s after the last request she is still connected", line is not None and line["connected"] and page["state"] == "connected", ana.told())
    check("and told so", page["status"].startswith(GOES_ON) and "microphone, camera" in page["note"])
    waited = [(end - start) / 1000 for start, end in hung("/v1/guest/media/rtc/state") if end is not None]
    check("a request about the call is given up after 8 s", len(waited) >= 2 and all(7.9 < x < 11 for x in waited), "%s" % ["%.1f" % x for x in waited])
    on_air = now() - 6, now() - 1
    # What the devices themselves gave, not what is sent of it.
    ana.page.run("globalThis.__tracks=[...document.getElementById('view').srcObject.getTracks(),...__peers.at(-1).getSenders().map(s=>s.track).filter(Boolean)]")
    live = lambda: ana.page.run("__tracks.filter(x=>x.readyState==='live').map(x=>x.kind)")
    check("camera and microphone are on", {"audio", "video"} <= set(live()), live())
    ana.page.press("#leave")
    wait("Leave switches both off at once", 1, lambda: not live(), 0.02)
    left, told = now(), ana.look()
    # The page also reports its devices there every 5 s, and those requests are given up after 10 s.
    leaves = lambda: ana.page.run("__hung.filter(x=>x.path==='/v1/guest/act'&&JSON.parse(x.body).act==='Leave').map(x=>[x.to,x.kept])")
    check("while the lobby has not answered, asked once and also for a tab that is closed now", leaves() == [[None, True]], leaves())
    check("the call is over and the page says so", told["state"] == "closed" and told["status"].startswith("You left."), ana.told())
    time.sleep(6)
    check("and the request still hangs", leaves() == [[None, True]], leaves())
    quiet = left + 1.5, now()
    studio.cli("record", "stop", "--wait")
    time.sleep(1)
    ana.page.clean("Ana's page", faults=True)
    held.remove(studio.stop)
    studio.stop()
    take = Take(studio.record, early=began - asked)
    print("  info " + take.story(), flush=True)
    check("her voice is in Program while the requests hang", take.tone(*on_air, LOW) > 0.05, "%.3f" % take.tone(*on_air, LOW))
    share, colours = take.colours(*on_air)
    check("and her camera", colours == RED_BLUE and share > 0.95, "%s %.2f" % (colours, share))
    check("after Leave her voice is gone", take.tone(*quiet, LOW) < 0.001, "%.5f" % take.tone(*quiet, LOW))
    return "one guest whose page is stuck"


SLIDES = "<title>SLIDES</title><style>body{margin:0;display:flex;height:100vh}div{flex:1}i{position:fixed;left:0;right:0;top:45%;height:9%;background:#fff;animation:a 1s infinite alternate}" \
         "@keyframes a{to{top:55%}}</style><div style='background:#ff0'></div><div style='background:#0ff'></div><i></i>"


# The studio is behind another port of this computer, and may not be reached beside it. ICE takes any path that answers.
DETOUR = """{const P=RTCPeerConnection.prototype,real=P.setRemoteDescription;P.setRemoteDescription=function(d){
  const sdp=d.sdp.split('\\r\\n').filter(l=>!/^a=candidate:\\S+ \\d+ tcp /i.test(l)).map(l=>/^a=candidate:/.test(l)?l.replace(/ %d typ /,' %d typ '):l).join('\\r\\n');
  return real.call(this,{type:d.type,sdp});};}0"""


# A voice without pauses: another of eight pitches every 100 ms. A break is a silence in it, speech that was thrown away a pitch
# that never came.
PITCHES = [500 + 150 * k for k in range(8)]


def scale(path):
    sound = []
    for i in range(int(9.6 * 48000)):
        turn = 2 * math.pi * PITCHES[i // 4800 % 8] * i / 48000
        sound.append(int(9000 * math.sin(turn) + 3000 * math.sin(2 * turn)))
    with wave.open(path, "wb") as out:
        out.setparams((1, 2, 48000, 0, "NONE", ""))
        out.writeframes(struct.pack("<%dh" % len(sound), *sound))


def listen(take, start, end):
    """Between two times: the silences of the voice in ms, and how many pitches were passed over."""
    size, rows = 320, []
    waves = [([math.cos(2 * math.pi * hz * i / 16000) for i in range(size)], [math.sin(2 * math.pi * hz * i / 16000) for i in range(size)]) for hz in PITCHES]
    for at in range(int(start * 16000), min(int(end * 16000), len(take.sound)) - size, size):
        piece = take.sound[at:at + size]
        power = [sum(v * c for v, c in zip(piece, cos)) ** 2 + sum(v * s for v, s in zip(piece, sin)) ** 2 for cos, sin in waves]
        rows.append((math.sqrt(sum(v * v for v in piece) / size), power.index(max(power))))
    usual = sorted(level for level, _ in rows)[len(rows) // 2]
    silences, passed, quiet, last, before = [], 0, 0, None, None
    for level, pitch in rows:
        if level < usual * 0.1:
            quiet, before = quiet + 20, None
            continue
        if quiet:
            silences.append(quiet)
        quiet = 0
        # A pitch counts once two windows in a row have it.
        if pitch == before and pitch != last:
            passed += (pitch - last - 1) % 8 if last is not None else 0
            last = pitch
        before = pitch
    return usual, silences + [quiet] * (quiet > 0), passed


def stall(held):
    """The packets of a call over WebRTC stand still now and then, and at the end its microphone gives nothing although it is on. 80 ms are not noticed. 200 ms break the voice, are counted and
    take nothing of what was said: the daemon's count and Program's recording say so, each for itself."""
    (eyes, _), _ = devices()
    mouth = "%s/scale.wav" % WORK
    scale(mouth)
    studio = Studio("stall", [5], [])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    line = HeldLine(studio.rtc, udp=True)
    held.append(line.stop)
    browser = Chromium("ana", studio.ca, eyes, mouth)
    held.append(browser.close)
    print("browser %s" % browser.version, flush=True)
    ana = Guest(studio, browser, "Ana")
    ana.page.run(DETOUR % (studio.rtc, line.port))
    ana.enter(5)
    wait("Ana is over WebRTC", 10, lambda: ana.look()["state"] == "connected", 0.2)
    studio.take(5)
    pair, carried = ana.look().get("pair") or ["", ""], line.carried
    check("her packets go through the line that can stand still", pair[1].endswith(":%d" % line.port), pair)
    # The voice's queue comes to rest.
    time.sleep(20)
    check("and only there", line.carried - carried > 100_000, "%d bytes" % (line.carried - carried))
    asked = time.time()
    studio.cli("record", "start", "--wait")
    began = time.time()
    me, rounds = int(ana.id), []
    calm = breaks(studio)[me]
    time.sleep(10)
    calm = breaks(studio)[me] - calm
    # By the model of the queue 80 ms never break a voice at 25 pictures a second. 200 ms always do the first time. After it
    # she waits as much longer as that stall needed, for three minutes, so neither the second nor 150 ms break it again.
    for ms, times, rest in ((80, 5, 3), (200, 2, 40), (150, 2, 10)):
        before, pictures = breaks(studio)[me], ana.look()["out_video"]["frames"]
        spans = []
        for _ in range(times):
            spans.append(line.hold(ms))
            if ms == 200 and len(spans) == 1:
                row = wait("the operator reads that the voice is late", 5, lambda: next((row for row in ana.lines() if row["guest"]["slot"] == ana.slot and row.get("voice_late_ms")), None), 0.2)[0]
                late, purpose = row["voice_late_ms"], row.get("voice_held_ms") or 0
                check("by no more than the stall can explain, a part of it on purpose", 20 <= purpose <= min(late, 160) and late <= 300, "%d ms, %d on purpose" % (late, purpose))
            time.sleep(rest)
        count, sent = breaks(studio)[me] - before, ana.look()["out_video"]["frames"] - pictures
        rounds.append((ms, spans, count, max((b - a) * 1000 for a, b in spans)))
        check("the camera goes on through stalls of %d ms" % ms, sent > times * rest * 5, "%d pictures in %d s" % (sent, times * rest))
    page = ana.look()
    check("it is still the first connection", page["state"] == "connected" and page["tries"] == 1, ana.told())
    told = next(row for row in ana.lines() if row["guest"]["slot"] == ana.slot)
    check("the operator reads the same count as an agent", told.get("voice_underruns") == breaks(studio)[me], told.get("voice_underruns"))
    studio.cli("record", "stop", "--wait")
    missing = lambda: next(row for row in ana.lines() if row["guest"]["slot"] == ana.slot).get("voice_missing_s")
    count = breaks(studio)[me]
    check("while she is heard nothing is missing", not missing(), missing())
    # The page still thinks that it sends her microphone, and does not put it back.
    ana.page.run("(async()=>{const s=__peers.at(-1).getSenders().find(s=>s.track&&s.track.kind==='audio');globalThis.__mute=s;await s.replaceTrack(null);s.replaceTrack=()=>Promise.resolve();return 0})()")
    took = wait("the operator is told that no sound comes from her microphone", 6, missing, 0.1)[1]
    row = voices(studio)[me]
    check("after two seconds, and an agent too", took > 1.5 and row["warning"] == "missing" and row["missingSeconds"] >= 2, "%.1f s, %s" % (took, row["missingSeconds"]))
    ana.share("mic", False)
    wait("once she switches it off she is not missed any more", 5, lambda: not missing(), 0.1)
    ana.page.run("delete __mute.replaceTrack;0")
    ana.share("mic")
    time.sleep(4)
    check("switched on again she is heard, and none of it was a break", not missing() and breaks(studio)[me] == count, "missing %s, %d breaks after %d" % (missing(), breaks(studio)[me], count))
    ana.page.clean("Ana's page", faults=True)
    held.remove(studio.stop)
    studio.stop()
    # A time here is up to `early` later in the file.
    take, early = Take(studio.record), began - asked
    judged = []
    for ms, spans, count, longest in rounds:
        # Late speech would have been cut within two seconds of a stall.
        heard = [listen(take, a - began - 0.5, b - began + early + 2.4) for a, b in spans]
        silences, passed = [x for _, row, _ in heard for x in row], sum(n for _, _, n in heard)
        print("  info %d stalls of %d ms (%.0f at most): the daemon counts %d, Program has silences of %s ms, %d pitches passed over"
              % (len(spans), ms, longest, count, silences or "no", passed), flush=True)
        judged.append((ms, spans, count, longest, heard, silences, passed))
    level, silences, passed = listen(take, 2, 9)
    # Holes that the daemon did not count point to the browser or to this test's voice, which it may have taken for noise.
    check("without a stall her voice is whole in Program", level > 0.02 and not silences and not passed,
          "level %.3f, silences %s, %d pitches passed over; the daemon counts %d in these 10 s" % (level, silences, passed, calm))
    for ms, spans, count, longest, heard, silences, passed in judged:
        if ms == 80 and longest > 100:
            print("  NOTE the line stood still for %.0f ms, so nothing is said about short stalls" % longest, flush=True)
            continue
        if ms == 80:
            check("stalls of 80 ms are not heard and not counted", not silences and count == 0)
        elif ms == 150:
            if longest > 170:
                print("  NOTE the line stood still for %.0f ms, so nothing is said about the usual stall" % longest, flush=True)
            else:
                check("since her first break the usual stall of 150 ms is not heard", not silences and count == 0, "%s, %d" % (silences, count))
        else:
            check("the first stall of %d ms breaks the voice" % ms, len(heard[0][1]) == 1, heard[0][1])
            if longest <= 220:
                check("the same stall again does not break it", not heard[1][1], heard[1][1])
            check("no stall breaks it twice, and each break is counted", all(len(row) <= 1 for _, row, _ in heard) and len(silences) <= count <= 2 * len(spans), "%d for %d silences" % (count, len(silences)))
        check("nothing that she said during stalls of %d ms is missing" % ms, passed == 0, "%d pitches" % passed)
    return "one guest whose line stands still"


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
    # A tab is captured in its window's size, not in an emulated one.
    slides.call("Emulation.clearDeviceMetricsOverride")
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
    # Packets without a picture may come: the browser measures the line with them.
    alone = ana.look()
    check("the permission alone sends nothing", "screen" not in alone["note"] and not alone.get("out_video2", {}).get("frames"), ana.told())

    def seen(name, number, seconds=3):
        """Input `number` on Program for some seconds."""
        studio.take(number)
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
    studio.take(7)
    time.sleep(1.5)
    ana.page.press("#screenshare")
    stopped = now()
    if os.environ.get("FM_RTC_STALL"):
        import signal
        studio.child.send_signal(signal.SIGSTOP)
        threading.Timer(float(os.environ["FM_RTC_STALL"]), studio.child.send_signal, (signal.SIGCONT,)).start()
    time.sleep(1.5)
    spans.append(("stopped by the guest", now(), now() + 3))
    time.sleep(3)
    check("the page says so", "screen" not in ana.look()["note"] and "camera" in ana.look()["note"], ana.told())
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
        frame = int((since + until) / 2 + take.early) * take.rate
        print("  info %s: %s" % (name, " | ".join(" ".join(reds(take.pixel(frame, x, y)) for x in range(2, 64, 6)) for y in (3, 9, 18, 27, 33))), flush=True)
        want = {"screen": slide, "screen again": slide, "over the camera": slide, "camera": face, "camera is back": face}.get(name, empty)
        check("on Program: " + name, colours == want and share > 0.95, "%s %.2f" % (colours, share))
    return "one screen on three inputs"


def firefox(held):
    """Another engine: Firefox against Chromium, on one Program."""
    (eyes, mouth), _ = devices()
    # Prefer the machine address. In an offline container the test-only
    # Firefox profile and Chromium flag explicitly permit loopback ICE.
    here = subprocess.run(["hostname", "-I"], capture_output=True, text=True).stdout.split()
    print("  info addresses: %s" % here, flush=True)
    studio = Studio("firefox", [5, 6], [], rtc=next((a for a in here if "." in a and not a.startswith("127.")), "127.0.0.1"))
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    fox = FirefoxGuests(studio.ca)
    held.append(fox.close)
    chrome = Chromium("ana", studio.ca, eyes, mouth)
    held.append(chrome.close)
    print("browsers %s and %s" % (fox.version, chrome.version), flush=True)
    foxy, ana = Guest(studio, fox, "Foxy"), Guest(studio, chrome, "Ana")
    foxy.enter(5)
    ana.enter(6)
    for guest in (foxy, ana):
        try:
            got, took = wait(guest.name + " is over WebRTC", 20, lambda: (lambda x: x if x["state"] == "connected" and x.get("in_video", {}).get("frames") else None)(guest.look()), 0.2)
        except Exception:
            raise Failed("WebRTC connection failed: " + guest.told()) from None
        print("  info " + guest.told(), flush=True)
    studio.take(5)
    asked = time.monotonic()
    studio.cli("record", "start", "--wait")
    began = time.monotonic()
    now = lambda: time.monotonic() - began
    time.sleep(1)
    a = foxy.look()
    time.sleep(6)
    b, first = foxy.look(), now()
    print("  info Firefox: %s" % json.dumps({k: b[k] for k in b if k.startswith(("in_", "out_"))}), flush=True)
    check("Firefox plays the return feed", b["in_video"]["frames"] - a["in_video"]["frames"] > 30 and b["shown"], "%d pictures in 6 s" % (b["in_video"]["frames"] - a["in_video"]["frames"]))
    seen = ana.look()
    check("Chromium sees Firefox's camera as Program", seen["shown"], "%s %s" % (seen.get("left"), seen.get("right")))
    foxy.share("mic", False)
    time.sleep(0.6)
    muted = now()
    time.sleep(4)
    muted = muted, now()
    foxy.share("cam", False)
    time.sleep(1.5)
    dark = now()
    time.sleep(3)
    dark = dark, now()
    foxy.share("cam")
    foxy.share("mic")
    time.sleep(2)
    again = now()
    time.sleep(3)
    again = again, now()
    studio.take(6)
    time.sleep(2)
    c = foxy.look()
    check("Firefox sees Chromium's camera", (reds(c["left"]), reds(c["right"])) == RED_BLUE, "%s %s" % (c["left"], c["right"]))
    studio.cli("guest", "remove", foxy.id)
    wait("Firefox is told of the removal", 10, lambda: foxy.page.run("__peers.at(-1).connectionState") == "closed", 0.1)
    studio.cli("record", "stop", "--wait")
    time.sleep(1)
    held.remove(studio.stop)
    studio.stop()
    take = Take(studio.record, early=began - asked)
    # Its test picture is one colour that drifts, a little in each picture.
    rate = lambda span: len({bytes(take.pixel(f, 32, 18)) for f in range(int((span[0] + take.early) * take.rate), int((span[1] + take.early) * take.rate))}) / (span[1] - span[0])
    check("Firefox's camera moves on Program", rate((1, first)) > 4, "%.1f new colours a second" % rate((1, first)))
    check("Firefox's voice is on Program", take.tone(1, 5, FOX_TONE) > 0.02, "%.3f" % take.tone(1, 5, FOX_TONE))
    # Ana speaks meanwhile, and the edges of her tone reach every frequency a little: compare with neighbours.
    loud, floor = take.tone(*muted, FOX_TONE), max(take.tone(*muted, FOX_TONE + off) for off in (-90, -60, 60, 90))
    print("  info by second while muted: %s, neighbours %.4f" % (["%.4f" % take.tone(muted[0] + k, muted[0] + k + 1, FOX_TONE) for k in range(3)], floor), flush=True)
    check("mute", loud < max(0.004, 2 * floor) and loud < 0.02, "%.4f" % loud)
    check("camera off", rate(dark) < 1, "%.1f new colours a second" % rate(dark))
    check("and both again", rate(again) > 4 and take.tone(*again, FOX_TONE) > 0.02, "%.1f, %.3f" % (rate(again), take.tone(*again, FOX_TONE)))
    return "Firefox and Chromium in one show"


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
        time.sleep(1.5)
        print("  info return pictures so far: %s" % [g.look().get("in_video", {}).get("frames") for g in guests], flush=True)
        if n + 1 in (1, 2, 4, 8):
            time.sleep(3)
            now = cost()
            rows.append((n + 1, now))
            print("  info %d guest(s): daemon %.0f%%, FFmpeg %.0f%% of one CPU in %d processes, %d + %d MiB" % (n + 1, now[0], now[1], now[4], now[2], now[3]), flush=True)
    a, start = [g.look() for g in guests], time.monotonic()
    time.sleep(20)
    b, seconds = [g.look() for g in guests], time.monotonic() - start
    check("every guest is connected and in the show", len(studio.people()) == count and all(x["state"] == "connected" for x in b), count)
    for guest, x in zip(guests, b):
        check("%s has a return picture" % guest.name, "in_video" in x and x["in_video"]["frames"] > 0, guest.told() if "in_video" not in x else "")
    back = [(y["in_video"]["frames"] - x["in_video"]["frames"]) / seconds for x, y in zip(a, b)]
    sent = [(y["out_video"]["frames"] - x["out_video"]["frames"]) / seconds for x, y in zip(a, b)]
    lost = sum(y["in_" + k]["lost"] - x["in_" + k]["lost"] for x, y in zip(a, b) for k in ("audio", "video"))
    dropped = sum(y["in_video"]["dropped"] - x["in_video"]["dropped"] for x, y in zip(a, b))
    heard = [y["in_audio"]["packets"] - x["in_audio"]["packets"] for x, y in zip(a, b)]
    check("every guest gets the return", min(back) > 6 and min(heard) > 45 * seconds, "%.1f to %.1f pictures/s, %d packets lost, %d pictures dropped" % (min(back), max(back), lost, dropped))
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
        line = {"show": show, "stuck": stuck, "stall": stall, "screen": screen, "firefox": firefox, "crowd": crowd}[name](held)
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
