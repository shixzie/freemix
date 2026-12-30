"""See talk_delay.sh. All times are of this computer's one clock: from the first sample of a word at the operator's
microphone to the sound of it on the monitor of the loudspeaker, or in a packet at the telephone."""
import random, re, statistics, sys
WAY = ("node", "page", "guest", "phone")
if sys.argv[1] == "judge":
    rows = [[float(v) for v in line.split()] for line in open(sys.argv[2])]
    most = [float(v) for v in sys.argv[3:]] or [1e9] * 4
    good = len(rows) >= 40
    for k, way in enumerate(WAY):
        got = sorted(r[k] for r in rows)
        middle, late = statistics.median(got), got[int(len(got) * 0.95)]
        fine = middle <= most[k]
        good &= fine
        print("%s from the operator's microphone to the %s: median %.0f ms, p95 %.0f, %.0f to %.0f, %d words%s" % ("PASS" if fine else "FAIL",
              ("node's loudspeaker", "listening page's loudspeaker", "guest's loudspeaker", "telephone's network port")[k], middle, late, got[0], got[-1], len(got), "" if fine else ", %.0f allowed" % most[k]))
    print("  the daemon's microphone queue held %.0f ms in the middle" % statistics.median(r[4] for r in rows))
    print("PASS talk_delay" if good else "FAIL talk_delay")
    sys.exit(not good)

sys.argv = sys.argv[:1]
from intercom_daemon import *
WORDS, TICK, LOUD = int(os.environ.get("FM_WORDS", "25")), 960, 0.25
PCMU = [0] * 256
for code in range(256):
    c = ~code & 255
    v = (((c & 15) << 3) + 132 << (c >> 4 & 7)) - 132
    PCMU[code] = -v if c & 128 else v


class Phone(threading.Thread):
    """The least that is a telephone: one call out, silence sent, and when loud sound comes in. It has no buffer."""
    def __init__(self, sip):
        super().__init__(daemon=True)
        self.to, self.on, self.loud = ("127.0.0.1", sip), True, []
        self.s, self.rtp = (socket.socket(socket.AF_INET, socket.SOCK_DGRAM) for _ in range(2))
        for s in (self.s, self.rtp):
            s.bind(("127.0.0.1", 0))
        me = "127.0.0.1:%d" % self.s.getsockname()[1]
        self.head = lambda method, to: ("%s sip:1234@127.0.0.1:%d SIP/2.0\r\nVia: SIP/2.0/UDP %s;branch=z9hG4bK%s\r\nMax-Forwards: 70\r\nFrom: \"Pat\" <sip:pat@%s>;tag=a1\r\nTo: %s\r\n"
                                        "Call-ID: delay@%s\r\nCSeq: 1 %s\r\nContact: <sip:pat@%s>\r\n" % (method, sip, me, method, me, to, me, method, me)).encode()
        sdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio %d RTP/AVP 0\r\na=rtpmap:0 PCMU/8000\r\na=ptime:20\r\na=sendrecv\r\n" % self.rtp.getsockname()[1]
        self.s.settimeout(20)
        self.invite = self.head("INVITE", "<sip:1234@127.0.0.1:%d>" % sip) + ("Content-Type: application/sdp\r\nContent-Length: %d\r\n\r\n%s" % (len(sdp), sdp)).encode()
        self.s.sendto(self.invite, self.to)

    def answered(self):
        while True:
            text = self.s.recv(65536).decode(errors="replace")
            status = int(text.split()[1]) if text.startswith("SIP/2.0") else 0
            if status >= 300:
                raise Failed("the telephone is refused: " + text[:200])
            if status == 200:
                self.s.sendto(self.head("ACK", re.search(r"(?im)^To: *(.+?)\r$", text).group(1)) + b"Content-Length: 0\r\n\r\n", self.to)
                self.media = (re.search(r"(?m)^c=IN IP4 (\S+)", text).group(1), int(re.search(r"(?m)^m=audio (\d+)", text).group(1)))
                self.rtp.settimeout(0.01)
                self.start()
                return

    def run(self):
        n, due = 0, time.monotonic()
        while self.on:
            if time.monotonic() >= due:
                self.rtp.sendto(struct.pack(">BBHII", 128, 0, n & 65535, n * 160, 7) + b"\xff" * 160, self.media)
                n, due = n + 1, due + 0.02
            try:
                got = self.rtp.recv(2048)
            except OSError:
                continue
            if len(got) > 12 and got[1] & 127 == 0 and max(abs(PCMU[b]) for b in got[12:]) > 1500:
                self.loud.append(time.time())

    def onset(self, since):
        return next((t for t in list(self.loud) if t >= since), None)


class Set(Crew):
    """The crew's show with a camera that a capture node sends."""
    def shape(self, p):
        super().shape(p)
        model = next(r for r in p["inputs"] if r["id"]["value"] == 5)
        strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 5)
        p["inputs"].append(dict(json.loads(json.dumps(model)), id={"value": 8}, name="Camera", kind={"Device": {"stable_key": "relay:cam:av:video:uid:Talker-1",
                           "capture": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1}, "audio_device": "relay"}}}))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": 8}))
        if 2 not in [o["id"]["value"] for o in p["outputs"]]:
            p["outputs"].append(dict(json.loads(json.dumps(p["outputs"][0])), id={"value": 2}, name="Return"))


def measure(held):
    said = lambda *w: subprocess.run([str(x) for x in w], check=True, capture_output=True, text=True).stdout.strip()
    relay, sip = free_port(), free_port(socket.SOCK_DGRAM)
    own, keys, grant, helper = WORK + "/relay", WORK + "/node", WORK + "/relay.json", WORK + "/talker"
    shutil.copy("tools/e2e/node_talker.py", helper)
    os.chmod(helper, 0o755)
    code = said(BIN + "/freemixd", "relay", "code", "--dir", own)
    said(BIN + "/freemixd", "relay", "approve", "--dir", own, "--node-id", "cam", "--code", said(BIN + "/freemix-capture-node", "relay-code", "--key-dir", keys), "--sources", "camera")
    with open(grant, "w") as f:
        json.dump({"version": 1, "port": relay, "sealed": own, "returns": [{"node": "cam", "output": 2}]}, f)
    studio = Set("delay", [5, 6], extra=["--allow-capture", "8", "--capture-relay", grant, "--sip-listen", "127.0.0.1:%d" % sip])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    cli = lambda *words: studio.cli("intercom", *words)
    cli("set", 1, "name=Crew", "page=on", "output=2")

    os.environ["PULSE_SINK"] = "fm_guest"
    ear = {"guest": Loudspeaker("fm_guest")}
    held.append(ear["guest"].close)
    voice(WORK + "/bo.wav", BO)
    browser = Chromium("bo", studio.ca, None, WORK + "/bo.wav")
    held.append(browser.close)
    bo = Guest(studio, browser, "Bo", camera=False)
    bo.enter(5, share=("mic",))
    wait("the guest is over WebRTC", 15, lambda: bo.look()["state"] == "connected", 0.2)
    cli("hear", 1, 5)
    reader = Browsing(studio, held)
    ear["page"] = reader.ear
    reader.page.press("#start")

    phone = Phone(sip)
    call = wait("the telephone rings", 10, lambda: next(iter(json.loads(studio.cli("sip", "list", "--json"))["calls"]), None), 0.1)[0]
    studio.cli("sip", "answer", call["call"], 6)
    phone.answered()
    held.append(lambda: setattr(phone, "on", False))
    ear["phone"] = phone
    cli("hear", 1, 6)

    ear["node"] = Loudspeaker("fm_node")
    held.append(ear["node"].close)
    log = open(WORK + "/node.log", "w")
    node = subprocess.Popen([BIN + "/freemix-capture-node", "relay", "--studio", "127.0.0.1:%d" % relay, "--studio-code", code, "--key-dir", keys, "--node-id", "cam", "--camera-helper", helper,
                             "--camera", "av:video:uid:Talker-1", "--microphone", "av:audio:uid:Mic-1", "--speaker", "pulse:fm_node", "--speaker-player", os.environ["PACAT"]],
                            stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    held.append(node.kill)
    wait("the node hears the studio", 20, lambda: "sound arrives" in open(log.name).read(), 0.1)

    desk = Operator(studio)
    desk.start()
    held.append(lambda: setattr(desk, "on", False))
    desk.talk(1, True)
    time.sleep(3)
    check("nobody hears anything before the first word", all(ear[k].quiet(1) for k in ("node", "page")) and not phone.loud, [k for k in ("node", "page") if not ear[k].quiet(1)])
    rows, spoiled, silent, dice = [], 0, 0, random.Random(time.time())
    for n in range(WORDS + 2):
        began = time.time()
        desk.first, desk.level = None, LOUD
        time.sleep(0.25)
        queue = desk.talk(1, True)["mic_frames"] / 48
        desk.level = 0.0
        # Quiet for longer than any way takes, and never in step with the pictures.
        time.sleep(0.75 + dice.random() * 0.1)
        late = [ear[k].onset(began) for k in WAY]
        if desk.missing(began) and not desk.why:
            # A word that was not sent whole measures nothing, and may come late into the next one.
            spoiled += 1
            causes = [cause for at, cause in list(desk.left_out) if at >= began]
            silent += causes.count(desk.DAEMON) > causes.count(desk.SCRIPT)
            time.sleep(1)
            continue
        if None in late:
            raise Failed("word %d is not heard: %s, %s" % (n, dict(zip(WAY, late)), desk.why))
        # The first two may find a buffer that is still settling.
        if n >= 2:
            rows.append([(t - desk.first) * 1000 for t in late] + [queue])
    # A Loudspeaker's time is that of the end of its 10 ms.
    for r in rows:
        for k in range(3):
            r[k] -= 10
    check("words were measured", rows, "%d, and %d left out of the table because blocks of them were not sent; %s" % (len(rows), spoiled, desk.lateness()))
    check("at most one word was lost because the daemon did not answer in time", silent <= 1, "%d of %d; %s" % (silent, WORDS + 2, desk.lateness()))
    print("  this run: " + ", ".join("%s %.0f" % (way, statistics.median(r[k] for r in rows)) for k, way in enumerate(WAY)))
    desk.level, desk.first = LOUD, None
    time.sleep(6.5)
    for way in ("node", "page", "guest"):
        usual, holes, parts = ear[way].dropouts(time.time() - 5, time.time() - 0.5)
        check("five steady seconds at the %s have no hole" % way, usual > 0.1 and holes <= (1 if way != "guest" else 3) and parts >= 40, "%.3f for 0.25, %d of %d tenths differ, %s" % (usual, holes, parts, desk.lateness(time.time() - 7)))
    check("the operator's session had no fault", desk.why is None, "%s%s" % (desk.why + "; " if desk.why else "", desk.lateness()))
    desk.on = False
    desk.join(3)
    with open(os.environ["FM_TABLE"], "a") as f:
        for r in rows:
            f.write(" ".join("%.2f" % v for v in r) + "\n")


held = []
try:
    measure(held)
    print("PASS a run", flush=True)
except (Failed, OSError, subprocess.SubprocessError, StopIteration, KeyError) as e:
    print("FAIL %r" % e, flush=True)
    sys.exit(1)
finally:
    for close in reversed(held):
        try:
            close()
        except Exception as e:
            print("  NOTE closing: %r" % e, flush=True)
