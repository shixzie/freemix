"""What the rtc_*.py scripts share: a daemon with guests over HTTPS and WebRTC, operated only
through freemix-cli, and real Chromium guests on the daemon's own page. Linux only."""
import json, math, os, re, secrets, shutil, signal, socket, struct, subprocess, sys, threading, time, urllib.request

sys.path.insert(0, "tools/e2e")
import web_cdp
from web_cdp import BIN, WORK, Failed, Page, Socket, check, wait

HOST = "mixer.local"
TICK = os.sysconf("SC_CLK_TCK")


def free_port(kind=socket.SOCK_STREAM):
    """Below the range that outgoing connections get theirs from: one of those would keep the daemon from binding it,
    also for a while after it has closed."""
    while True:
        with socket.socket(socket.AF_INET, kind) as s:
            try:
                s.bind(("127.0.0.1", 20000 + secrets.randbelow(12000)))
                return s.getsockname()[1]
            except OSError:
                pass


def deep(value, name):
    """The first field of this name, wherever it is; an input as its number."""
    rows = value.values() if isinstance(value, dict) else value if isinstance(value, list) else []
    if isinstance(value, dict) and name in value:
        return value[name]["value"] if isinstance(value[name], dict) else value[name]
    return next((got for got in (deep(row, name) for row in rows) if got is not None), None)


def ffmpeg(*words):
    subprocess.run(["ffmpeg", "-v", "error", "-y", *words], check=True, stdin=subprocess.DEVNULL)


def camera(path, left, right, size="640x360"):
    """Two colours and a white bar that runs down, 2 s, so that nobody else's picture looks like it."""
    w, h = size.split("x")
    ffmpeg("-f", "lavfi", "-i", "color=%s:s=%s:r=20:d=2" % (left, size), "-f", "lavfi", "-i", "color=%s:s=%dx%s:r=20:d=2" % (right, int(w) // 2, h),
           "-f", "lavfi", "-i", "color=white:s=%sx20:r=20:d=2" % w,
           "-filter_complex", "[0][1]overlay=W/2:0[a];[a][2]overlay=0:'mod(t*%s/2,%s)'" % (h, h), "-pix_fmt", "yuv420p", path)


def voice(path, tone):
    """0.6 s of a tone with overtones and 0.4 s of quiet, over and over: a browser removes a steady one as noise."""
    ffmpeg("-f", "lavfi", "-i", "aevalsrc='if(lt(mod(t,1),0.6),0.3*sin(2*PI*%d*t)+0.12*sin(4*PI*%d*t),0)':s=48000:d=10" % (tone, tone), "-ac", "1", path)


class Studio:
    def __init__(self, name, inputs, rules=(), extra=(), rtc="127.0.0.1", web="127.0.0.1", env={}, tls=None):
        """`inputs` carry guests: silent colour inputs, made here. `web` is where the page is served, with a
        certificate of the daemon's own, or with `tls`, the files of one and its key."""
        self.name, self.inputs = name, inputs
        self.web, self.control = int(os.environ.get("FM_RTC_WEB_PORT", 0)) or free_port(), free_port()
        self.rtc = free_port(socket.SOCK_DGRAM)
        self.bundle, self.state = "%s/%s.freemix" % (WORK, name), "%s/%s.state" % (WORK, name)
        self.record = "%s/%s.mkv" % (WORK, name)
        os.makedirs(self.state, mode=0o700)
        self.keys = {role: secrets.token_hex(32) for role in ("OPERATOR", "VIEWER", "ADMIN")}
        subprocess.run([BIN + "/freemix-cli", "new", self.bundle], check=True, stdout=subprocess.DEVNULL)
        self.prepare(rules)
        words = [BIN + "/freemixd", "serve", self.bundle, "--native-media", "--web-listen", "%s:%d" % (web, self.web), "--control-listen", "127.0.0.1:%d" % self.control,
                 "--web-state-dir", self.state, *(["--web-tls-cert", tls[0], "--web-tls-key", tls[1]] if tls else ["--web-tls"]), "--web-host", HOST, "--web-host", "127.0.0.1",
                 "--guest-voice", ",".join(map(str, inputs)), "--record-program", self.record]
        if rtc:
            words += ["--guest-rtc", "%s:%d" % (rtc, self.rtc)]
        if rules:
            words += ["--input-triggers", self.rules]
        self.log = open("%s/%s.log" % (WORK, name), "w")
        self.env = dict({k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}, HOME=WORK)
        self.child = subprocess.Popen(words + list(extra), stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log,
                                      env=dict(self.env, **{"FREEMIX_%s_TOKEN" % k: v for k, v in self.keys.items()}, **env))
        self.began = time.monotonic()

        def up():
            if self.child.poll() is not None:
                raise Failed("the daemon ended")
            try:
                return self.program() > 0
            except Failed as e:
                self.last = e
                return False
        try:
            wait("the daemon starts", 30, up, 0.2)
        except Failed:
            raise Failed("the daemon did not start") from None

    def prepare(self, rules):
        path = self.bundle + "/project.json"
        with open(path) as f:
            whole = json.load(f)
        p = whole["project"]
        rate = {"num": int(os.environ.get("FM_RTC_FPS", "25")), "den": 1}
        p["settings"]["frame_rate"] = rate
        size = os.environ.get("FM_RTC_CANVAS", "640x360").split("x")
        p["settings"]["video"].update(dims={"width": int(size[0]), "height": int(size[1])}, rate=rate)
        self.shape(p)
        with open(path, "w") as f:
            json.dump(whole, f)
        self.rules = WORK + "/%s.rules.json" % self.name
        with open(self.rules, "w") as f:
            json.dump({"rules": list(rules)}, f)

    def shape(self, p):
        """Inputs that carry guests are the demo's own bars, silent, and copies of one."""
        model = next(row for row in p["inputs"] if row["id"]["value"] == 1)
        strip = next(row for row in p["input_audio_strips"] if row["input"]["value"] == 1)
        for n in self.inputs:
            p["inputs"] = [r for r in p["inputs"] if r["id"]["value"] != n]
            p["input_audio_strips"] = [r for r in p["input_audio_strips"] if r["input"]["value"] != n]
            p["inputs"].append(dict(json.loads(json.dumps(model)), id={"value": n}, name="Guest input %d" % n, kind="Color"))
            p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": n}))
        p["shortcuts"] = [
            {"id": 8, "name": "Me", "action": {"Actions": {"actions": [{"Take": {"input": "Selected"}}]}}},
            {"id": 9, "name": "Bars", "action": {"Actions": {"actions": [{"Take": {"input": {"Fixed": {"input": {"value": 1}}}}}]}}}]

    def text(self):
        with open(self.log.name, errors="replace") as f:
            return f.read()

    def cli(self, *words, role="OPERATOR"):
        done = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *map(str, words)], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=40, env=dict(self.env, FREEMIX_CONTROL_TOKEN=self.keys[role]))
        if done.returncode:
            told = (done.stderr or done.stdout)[-500:]
            raise Failed("freemix-cli %s: %s%s" % (" ".join(map(str, words)), told, self.door() if "cannot reach" in told else ""))
        return done.stdout

    def door(self):
        """Why the control port cannot be reached: the CLI does not say. Asked from the same network, just after."""
        out = ["  the daemon: %s" % ("runs" if self.child.poll() is None else "ended with %s" % self.child.returncode)]
        for _ in range(3):
            began = time.monotonic()
            try:
                socket.create_connection(("127.0.0.1", self.control), 5).close()
                said = "opens"
            except OSError as error:
                said = repr(error)
            out.append("  port %d now: %s after %.3f s" % (self.control, said, time.monotonic() - began))
            time.sleep(0.2)
        for words in (["ss", "-Htan", "( sport = :%d or dport = :%d )" % (self.control, self.control)], ["ip", "-br", "address"], ["uptime"]):
            try:
                out.append("  %s: %s" % (words[0], subprocess.run(words, capture_output=True, text=True, timeout=10).stdout.strip().replace("\n", "\n    ")[:1500]))
            except (OSError, subprocess.SubprocessError) as error:
                out.append("  %s: %r" % (words[0], error))
        return "\n" + "\n".join(out)

    def program(self):
        """What freemix-cli says of the show."""
        done = subprocess.run([BIN + "/freemix-cli", "agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % self.control], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=40, env=dict(self.env, FREEMIX_CONTROL_TOKEN=self.keys["OPERATOR"]))
        if done.returncode:
            raise Failed("freemix-cli agent call: " + (done.stderr or done.stdout)[-500:])
        self.seen = json.loads(done.stdout)
        return int(deep(self.seen, "desiredProgram"))

    def take(self, number):
        """Puts an input on Program, as an agent with permission to switch would."""
        if self.program() == number:
            return
        for left in (4, 3, 2, 1, 0):  # the show may move on in between
            # Choosing what is chosen already is refused.
            self.program()
            ready = "const p = s;" if deep(self.seen, "preview") == str(number) else \
                "const p = await tools.switcher.preview({project: s.project, log: s.log, revision: s.revision, input: '%d', retryKey: 'p%d'});" % (number, time.monotonic_ns())
            code = """const s = await tools.show.get({});
%s
await tools.switcher.cut({project: s.project, log: s.log, revision: p.revision, retryKey: 'c%d'});
return 'taken';
""" % (ready, time.monotonic_ns())
            done = subprocess.run([BIN + "/freemix-cli", "code", "--control", "127.0.0.1:%d" % self.control, "--project", str(deep(self.seen, "project")), "--grant", "switch"],
                                  input=code, capture_output=True, text=True, timeout=40, env=dict(self.env, FREEMIX_CONTROL_TOKEN=self.keys["OPERATOR"]))
            if done.returncode == 0:
                break
            if not left:
                raise Failed("freemix-cli code: %s\n%s" % ((done.stderr or done.stdout)[-600:], json.dumps(self.seen)[:400]))
        wait("input %d is on Program" % number, 5, lambda: self.program() == number, 0.1)

    def people(self):
        return json.loads(self.cli("guests", "--json"))["people"]

    def person(self, guest):
        return next((p for p in self.people() if p["guest"] == guest), None)

    def invite(self, name):
        return json.loads(self.cli("guest", "invite", "name:" + name, "--json", role="ADMIN"))["invitation"]["code"]

    def url(self, path):
        return "https://%s:%d%s" % (HOST, self.web, path)

    @property
    def ca(self):
        return os.path.join(self.state, "web-tls", "ca", "cert.pem")

    def tree(self):
        """pid -> (command, CPU seconds, resident MiB) of the daemon and all below it."""
        up, rows = {}, {}
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                with open("/proc/%s/stat" % pid) as f:
                    head, rest = f.read().rsplit(") ", 1)
            except OSError:
                continue
            rest = rest.split()
            up[int(pid)] = int(rest[1])
            rows[int(pid)] = (head.split("(", 1)[1], (int(rest[11]) + int(rest[12])) / TICK, int(rest[21]) * os.sysconf("SC_PAGE_SIZE") / 2**20)
        out = {}
        for pid in rows:
            at = pid
            while at in up and at != self.child.pid:
                at = up[at]
            if at == self.child.pid:
                out[pid] = rows[pid]
        return out

    def stop(self):
        if self.child.poll() is not None:
            return
        begin = time.monotonic()
        below = set(self.tree()) - {self.child.pid}
        self.child.send_signal(signal.SIGTERM)
        try:
            code = self.child.wait(30)
        except subprocess.TimeoutExpired:
            self.child.kill()
            self.child.wait()
            print("  NOTE the daemon did not stop within 30 s of SIGTERM", flush=True)
            return
        left = [p for p in below if os.path.exists("/proc/%d" % p)]
        check("SIGTERM ends the daemon and its children", code == 0 and not left, "exit %d in %.1f s, %d left" % (code, time.monotonic() - begin, len(left)))


class Chromium(web_cdp.Browser):
    """With a camera and microphone of its own."""
    def __init__(self, name, trust, video=None, audio=None, more=(), shows=None, studio="127.0.0.1"):
        """`studio` is the address behind HOST. `shows` is the title of the tab that is picked when a page asks for a screen."""
        self.profile, home = "%s/%s.profile" % (WORK, name), "%s/%s.home" % (WORK, name)
        for one in (self.profile, home):
            shutil.rmtree(one, ignore_errors=True)
        store = home + "/.pki/nssdb"
        os.makedirs(store)
        for step in (["-N", "--empty-password"], ["-A", "-t", "C,,", "-n", "FreeMix", "-i", trust]):
            subprocess.run(["certutil", "-d", "sql:" + store] + step, check=True, capture_output=True)
        words = ["chromium", "--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--disable-extensions", "--disable-background-networking",
                 "--disable-component-update", "--disable-sync", "--disable-dev-shm-usage", "--autoplay-policy=no-user-gesture-required",
                 "--disable-background-timer-throttling", "--disable-renderer-backgrounding", "--disable-backgrounding-occluded-windows",
                 "--use-fake-device-for-media-stream",
                 "--host-resolver-rules=MAP %s %s, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1, EXCLUDE 198.51.100.10" % (HOST, studio)]
        # Headless Chromium otherwise excludes the only ICE interface in
        # an offline container. Keep the NAT and relay stories untouched.
        if studio == "127.0.0.1":
            words.append("--allow-loopback-in-peer-connection")
        # The fake permission window would also answer for the screen, with a test pattern.
        words.append("--auto-select-tab-capture-source-by-title=" + shows if shows else "--use-fake-ui-for-media-stream")
        self.asks = bool(shows)
        if video:
            words.append("--use-file-for-fake-video-capture=" + video)
        if audio:
            words.append("--use-file-for-fake-audio-capture=" + audio)
        self.child = subprocess.Popen(words + list(more) + ["--user-data-dir=" + self.profile, "--remote-debugging-port=0", "about:blank"],
                                      env=dict(os.environ, HOME=home), stdout=subprocess.DEVNULL, stderr=open("%s/%s.log" % (WORK, name), "ab"), start_new_session=True)
        ports = self.profile + "/DevToolsActivePort"
        wait("Chromium starts", 40, lambda: os.path.exists(ports) and open(ports).read().count("\n") >= 1)
        info = json.load(urllib.request.urlopen("http://127.0.0.1:%s/json/version" % open(ports).read().split()[0]))
        self.version = info["Browser"]
        self.ws = Socket(info["webSocketDebuggerUrl"])
        self.next, self.waiting, self.pages, self.lock = 0, {}, {}, threading.Lock()
        threading.Thread(target=self.listen, daemon=True).start()


FOX_TONE = 700


def FirefoxGuests(trust, more={}):
    """Firefox with its own test camera (a pattern that changes colour) and test tone."""
    import web_bidi
    # Without any sound device its audio clock stands still.
    if "PULSE_SERVER" not in os.environ:
        place = WORK + "/sound.sock"
        subprocess.run(["pulseaudio", "-n", "--daemonize=yes", "--exit-idle-time=-1", "--log-target=file:%s/pulse.log" % WORK, "--load=module-null-sink",
                        "--load=module-native-protocol-unix auth-anonymous=1 socket=" + place], env=dict(os.environ, HOME=WORK, XDG_RUNTIME_DIR=WORK), capture_output=True)
        wait("a sound server starts", 10, lambda: os.path.exists(place), 0.1)
        os.environ["PULSE_SERVER"] = "unix:" + place
    fox = web_bidi.Firefox("fox", trust, dict({
        "media.navigator.streams.fake": True, "media.navigator.permission.disabled": True, "media.navigator.audio.fake_frequency": FOX_TONE,
        "media.autoplay.default": 0, "media.autoplay.blocking_policy": 0, "media.peerconnection.ice.loopback": True,
    }, **more))
    fox.asks = False
    return fox


# Only watches: the page's own script makes and drives the connection.
SPY = """
globalThis.__peers=[];globalThis.__codes=[];globalThis.__hits=[];globalThis.__connectedClick=false;
// Keep only bounded, fixed categories. Never copy signaling bodies or click target names.
document.addEventListener('click',e=>{
  if(!e.isTrusted)return;
  const id=e.target.closest?.('#connect,#camshare,#micshare')?.id;
  const hit=['connect','camshare','micshare'].includes(id)?id:'other';
  if(hit==='connect')__connectedClick=true;
  __hits.push(hit);if(__hits.length>8)__hits.shift();
},true);
{const plain=fetch;globalThis.fetch=async(u,o)=>{const r=await plain(u,o);
  if(String(u).includes('/media/rtc')){__codes.push(r.status);if(__codes.length>8)__codes.shift();}return r;};}
if(globalThis.RTCPeerConnection){const Real=RTCPeerConnection;
globalThis.RTCPeerConnection=class extends Real{constructor(...a){super(...a);__peers.push(this);{const made=this.createDataChannel.bind(this);this.createDataChannel=(...b)=>{const c=made(...b);c.addEventListener('message',e=>{if(/^cut /.test(e.data)&&(globalThis.__said=e.data))(globalThis.__cuts=globalThis.__cuts||[]).push(performance.timeOrigin+performance.now());});return c;};}}};}
globalThis.__look=async()=>{
  const pc=__peers.at(-1),out={tries:__peers.length,state:pc?pc.connectionState:'none',note:document.getElementById('media').textContent,status:document.getElementById('status').textContent};
  if(pc&&pc.connectionState==='connected')for(const s of (await pc.getStats()).values()){
    if(s.type==='inbound-rtp')out['in_'+s.kind]={packets:s.packetsReceived,lost:s.packetsLost,frames:s.framesDecoded||0,dropped:s.framesDropped||0,energy:s.totalAudioEnergy||0,freezes:s.freezeCount||0};
    if(s.type==='outbound-rtp')out['out_'+s.kind+(s.mid>1?s.mid:'')]={packets:s.packetsSent,frames:s.framesSent||0,width:s.frameWidth||0,again:s.retransmittedPacketsSent||0};
    if(s.type==='candidate-pair'&&s.nominated&&s.state==='succeeded'){const all=await pc.getStats();out.pair=[s.localCandidateId,s.remoteCandidateId].map(id=>{const c=all.get(id);return c.candidateType+' '+(c.relayProtocol||c.protocol)+' '+c.address+':'+c.port;});}
  }
  const b=document.getElementById('screenshare');out.offer=!!b&&!b.hidden&&b.textContent;
  const v=document.getElementById('return');
  out.shown=!v.hidden&&v.videoWidth>0;
  if(out.shown){const c=document.createElement('canvas');c.width=c.height=8;const x=c.getContext('2d');x.drawImage(v,0,0,8,8);const d=x.getImageData(0,0,8,8).data;
    out.left=[...d.slice(4*(8*6+1),4*(8*6+1)+3)];out.right=[...d.slice(4*(8*6+6),4*(8*6+6)+3)];}
  return out;
};
"""


class Guest:
    """One guest, who does what a person would: name, devices, speaker test, wait, share, connect."""
    def __init__(self, studio, browser, name, camera=True):
        self.studio, self.name = studio, name
        self.context = browser.context()
        self.page = browser.page(self.context, 900, 900, False)
        if browser.asks:
            browser.call("Browser.grantPermissions", {"permissions": ["audioCapture", "videoCapture"], "origin": studio.url("").rstrip("/"), "browserContextId": self.context})
        if isinstance(browser, web_cdp.Browser):
            self.page.call("Page.addScriptToEvaluateOnNewDocument", {"source": SPY})
        else:
            browser.call("script.addPreloadScript", {"functionDeclaration": "()=>{%s}" % SPY, "contexts": [self.page.id]})
        try:
            self._join(studio, name, camera)
        except Exception:
            raise Failed("guest join failed: " + self.told()) from None

    def _join(self, studio, name, camera):
        self.page.open(studio.url("/guest#invite=" + studio.invite(name)))
        self.page.run("document.getElementById('name').value=%s" % json.dumps(name))
        self.page.press("#join")
        self.shown("#room")
        self.page.press("#micon")
        if camera:
            self.page.press("#camon")
        for turn in range(3):
            self.page.press("#tone")
            try:
                self.shown("#heard", 6)
                break
            except Failed:
                if turn == 2:
                    raise
                print("  info tone pending: " + self.told(), flush=True)
        self.page.press("#heard")
        self.id = wait(name + " waits in the lobby", 15, lambda: next((p["guest"] for p in studio.people() if p["name"] == name and p["report"]
                       and p["report"]["microphone"] == "Ready"), None), 0.2)[0]

    def shown(self, css, seconds=15):
        wait("%s sees %s" % (self.name, css), seconds, lambda: self.page.safe("!document.querySelector('%s').hidden" % css))

    def share(self, what, on=True):
        """Presses until the page shows it: a page that is drawn anew just then moves the button away from under the pointer."""
        want = "true" if on else "false"
        pressed = lambda: self.page.run("document.getElementById('%sshare').getAttribute('aria-pressed')" % what) == want
        if pressed():
            return
        wait(what + " can be shared", 10, lambda: not self.page.run("document.getElementById('%sshare').disabled" % what))
        for turn in range(3):
            self.page.press("#%sshare" % what)
            for _ in range(20):
                if pressed():
                    return
                time.sleep(0.05)
            print("  NOTE share pending: " + self.told(), flush=True)
        raise Failed("%s cannot press %sshare" % (self.name, what))

    def enter(self, input_id, share=("mic", "cam")):
        """Admitted, put on an input, and connected."""
        try:
            self._enter(input_id, share)
        except Exception:
            raise Failed("guest connection failed: " + self.told()) from None

    def _enter(self, input_id, share):
        s = self.studio
        s.cli("guest", "admit", self.id, "mic,camera,chat")
        s.cli("guest", "return", self.id, "program", "master")
        self.slot = s.person(self.id)["slot"]
        for what in share:
            self.share(what)
        wait("the studio can be reached", 15, lambda: not self.page.run("document.getElementById('connect').disabled"))
        self.press_connect()
        wait("guest connected", 20, lambda: any(line["guest"]["slot"] == self.slot for line in self.lines()), 0.2)
        s.cli("talk", "bind", self.slot, input_id, "--guest", self.id)
        self.input = input_id

    def press_connect(self):
        """Retry only a confirmed miss. A missing event is inconclusive."""
        for _ in range(3):
            if self.page.run("__connectedClick || __peers.length>0 || document.getElementById('connect').disabled"):
                return
            self.page.run("__hits.length=0")
            self.page.press("#connect")
            for _ in range(40):
                if self.page.run("__connectedClick || __peers.length>0 || document.getElementById('connect').disabled"):
                    return
                time.sleep(0.05)
            if not self.page.run("__hits.length===1 && __hits[0]!=='connect' && !__connectedClick"):
                return
            print("  NOTE missed Connect: " + self.told(), flush=True)
        raise Failed("missed Connect")

    def grant(self, text):
        self.studio.cli("guest", "allow", self.id, text)

    def lines(self):
        return json.loads(self.studio.cli("talk", "--json"))["lines"]

    def look(self):
        return self.page.run("__look()")

    def told(self):
        """Allow only connection metadata, even when the page failed."""
        try:
            codes, states, count, clicked, hits = self.page.run(
                "[__codes,__peers.slice(-8).map(p=>p.connectionState),__peers.length,__connectedClick,__hits]")
            return json.dumps({
                "status": [n for n in codes if type(n) is int and 100 <= n <= 599],
                "states": [v for v in states if v in ("new", "connecting", "connected", "disconnected", "failed", "closed")],
                "peers": count if type(count) is int else 0,
                "connect_received": clicked is True,
                "targets": [v for v in hits if v in ("connect", "camshare", "micshare", "other")],
            })
        except Exception:
            return "{}"


def reds(rgb):
    return "".join("RGB"[i] for i in range(3) if rgb[i] > 110) or "-"


class Take:
    """A finished recording, judged by the second."""
    def __init__(self, path, early=0):
        self.early = early
        self.w, self.h, self.rate = 64, 36, 25
        self.raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "fps=25,scale=64:36", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True).stdout
        sound = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:a:0", "-f", "f32le", "-ac", "1", "-ar", "16000", "-"], capture_output=True).stdout
        self.sound = struct.unpack("<%df" % (len(sound) // 4), sound)
        self.seconds = len(self.raw) / (self.w * self.h * 3) / self.rate

    def tone(self, start, end, hz):
        """Its strongest tenth of a second, as an amplitude."""
        best, n, start = 0, 1600, start + self.early
        for at in range(int(start * 16000), int(end * 16000) - n, n):
            piece = self.sound[at:at + n]
            if len(piece) < n:
                break
            c = sum(v * math.cos(2 * math.pi * hz * i / 16000) for i, v in enumerate(piece))
            s = sum(v * math.sin(2 * math.pi * hz * i / 16000) for i, v in enumerate(piece))
            best = max(best, 2 * math.hypot(c, s) / n)
        return best

    def pixel(self, frame, x, y):
        at = (frame * self.w * self.h + y * self.w + x) * 3
        return self.raw[at:at + 3]

    def colours(self, start, end):
        """(share of pictures, their most common colours left and right) between two times."""
        seen, start = {}, start + self.early
        for frame in range(int(start * self.rate), min(int(end * self.rate), len(self.raw) // (self.w * self.h * 3))):
            # Two rows, for the white bar covers one of them at times.
            pair = [min((self.pixel(frame, x, y) for y in (9, 27)), key=sum) for x in (16, 48)]
            key = tuple(reds(p) for p in pair)
            seen[key] = seen.get(key, 0) + 1
        if not seen:
            return 0, None
        top = max(seen, key=seen.get)
        return seen[top] / sum(seen.values()), top

    def story(self):
        """What the picture shows, second by second."""
        return " ".join("%d:%s" % (t, "/".join(self.colours(t - self.early, t + 1)[1] or "-")) for t in range(int(self.seconds)))

    def changes(self, start, end):
        """Pictures that differ from the one before."""
        size, n, start = self.w * self.h * 3, 0, start + self.early
        for frame in range(int(start * self.rate) + 1, int(end * self.rate)):
            a, b = self.raw[(frame - 1) * size:frame * size], self.raw[frame * size:(frame + 1) * size]
            n += len(b) == size and sum(abs(x - y) > 24 for x, y in zip(a[::7], b[::7])) > 8
        return n
