"""The case of ltc_alerts.sh. The sound of one file: 12 s of ltcgen's timecode, 12 s of nothing, 10 s that go on where the
clock would be by then, 10 s of nothing, and 30 s that are five seconds (125 frames) ahead of that."""
import http.client, json, os, re, subprocess, sys, time, urllib.parse

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from ltc_daemon import Daemon, Rate, build, LTC
from schedule_restart import check, note

TOOLS, WORK, BIN = os.environ["LTC_TOOLS"], os.environ["FM_WORK"], os.environ["FM_BIN"]
PARTS = [(0, 12, 0), (24, 10, 0), (44, 30, 5)]  # when, how long, how far ahead
WORDS = {"en": ("Timecode lost", "Timecode jumped"), "es": ("Código de tiempo perdido", "El código de tiempo saltó"), "ar": ("فُقد الرمز الزمني", "قفز الرمز الزمني")}


def prepare():
    rate = Rate(25, 1, 25, False, 48000, "25/1")
    base = 10 * 3600
    text = lambda s: time.strftime("%H:%M:%S:00", time.gmtime(s))
    bundle, _ = build(rate, text(base))
    inputs, graph, last = [], "", 0
    for i, (begin, length, ahead) in enumerate(PARTS):
        path = "%s/part%d.wav" % (WORK, i)
        subprocess.run([TOOLS + "/ltcgen", "-f", rate.ltcgen, "-s", "48000", "-t", text(base + begin + ahead), "-l", "00:00:%d:00" % length, path], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        inputs += ["-i", path]
        graph += "anullsrc=r=48000:cl=mono:d=%d[s%d];" % (begin - last, i) if begin > last else ""
        last = begin + length
    chain = "".join(("[s%d]" % i if i else "") + "[%d:a]" % (i + 1) for i in range(len(PARTS)))
    graph += "%sconcat=n=%d:v=0:a=1,apad[m];[m]aformat=channel_layouts=mono,pan=stereo|c0=0*c0|c1=c0[a]" % (chain, 2 * len(PARTS) - 1)
    movie = bundle + "/assets/clips/ltc.mov"
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "color=gray:s=320x180:r=25", *inputs, "-filter_complex", graph, "-map", "0:v", "-map", "[a]", "-t", "200",
                    "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", movie], check=True)
    return bundle


class Page:
    """The status page as a browser that has signed in gets it."""

    def __init__(self, daemon):
        self.port, self.jar = daemon.http, {}
        csrf = re.search(r"name='csrf' value='([0-9a-f]+)'", self.fetch("GET", "/pair")[1]).group(1)
        code, _ = self.fetch("POST", "/login", {"csrf": csrf, "page": "/status", "token": show.OPERATOR})
        check("the browser signs in", code in (302, 303), code)

    def fetch(self, method, path, form=None):
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        link.request(method, path, urllib.parse.urlencode(form) if form else None, {"Cookie": "; ".join("%s=%s" % c for c in self.jar.items()),
                     "Origin": "http://127.0.0.1:%d" % self.port, "Content-Type": "application/x-www-form-urlencoded"})
        answer = link.getresponse()
        for line in answer.headers.get_all("Set-Cookie") or []:
            name, value = line.split(";", 1)[0].split("=", 1)
            self.jar[name] = value
        body = answer.read().decode()
        link.close()
        return answer.status, body


def main():
    d = Daemon(prepare(), "--locale-dir", os.path.abspath("locale"))
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=show.ADMIN)

    def agent(method):
        r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, "{}", "--control", "127.0.0.1:%d" % d.control], capture_output=True, text=True, env=env, timeout=30)
        return r.stdout if r.returncode == 0 else "exit %d %s" % (r.returncode, r.stderr[-300:])

    d.must("the source is selected", "clock", "timecode", "input=%d" % LTC, "channel=2", "zone=UTC", "hold=1000")
    got = d.until("Locked", 8)
    check("the timecode is read", got.get("state") == "Locked", got)
    page = Page(d)
    time.sleep(2.2)
    alerts = lambda: json.loads(d.cli("alerts", "--json", token=show.VIEWER).stdout)
    counters = lambda: {r["metric"]: r.get("value") for r in json.loads(d.cli("stats", "--json", token=show.VIEWER).stdout)["rows"]}
    firing = lambda: {a["rule"]: a.get("value_milli") for a in alerts()["health"]["alerts"] if a["rule"].startswith("Timecode")}
    check("nothing is wrong while it is read", not firing() and counters().get("timecode.running_free") == 0, firing())

    def wait(state, seconds):
        d.until(state, seconds)
        return time.time()

    pulled = wait("Holding", 14)
    time.sleep(3)
    check("three seconds without it are no alert yet", not firing(), firing())
    while "TimecodeLost" not in firing() and time.time() < pulled + 9:
        time.sleep(0.1)
    after = time.time() - pulled
    now = firing()
    check("the alert comes after five seconds", "TimecodeLost" in now and 4.5 <= after <= 6.8, "%.1f s after the loss: %s" % (after, now))
    time.sleep(1.2)
    c = counters()
    check("the counters say how long the time runs on by itself", 5 <= (c.get("timecode.running_free") or 0) <= 9, c.get("timecode.running_free"))
    text = d.cli("alerts", token=show.VIEWER).stdout
    check("the console names it", "firing timecode_lost warning" in text, next((l for l in text.splitlines() if "timecode_lost" in l), text[:200]))
    said = agent("alerts.list")
    check("the agent's alerts.list has it", re.search(r"timecode_lost|TimecodeLost", said), said[:200])
    said = agent("stats.get")
    check("the agent's stats.get has the counter", "timecode.running_free" in said, said[:120])
    for l in WORDS:
        html = page.fetch("GET", "/status?lang=" + l)[1]
        check("the status page says so (%s)" % l, WORDS[l][0] in html and WORDS[l][1] not in html, "" if WORDS[l][0] in html else html[:300])
    back = wait("Locked", 12)
    time.sleep(2.2)
    check("back where the clock is by then: the alert is over, and nothing jumped", not firing() and counters().get("timecode.jumps") == 0, firing())
    wait("Holding", 14)
    back = wait("Locked", 16)
    while "TimecodeJump" not in firing() and time.time() < back + 4:
        time.sleep(0.1)
    now = firing()
    check("back five seconds ahead: a jump of 125 frames, within one", abs((now.get("TimecodeJump") or 0) - 125000) <= 1000, now)
    check("it is said within two seconds", time.time() - back < 2.5, "%.1f s" % (time.time() - back))
    time.sleep(1.5)
    check("and it is no longer lost", "TimecodeLost" not in firing() and counters().get("timecode.jumps") == 1, firing())
    for l in WORDS:
        html = page.fetch("GET", "/status?lang=" + l)[1]
        check("the status page names the jump (%s)" % l, WORDS[l][1] in html)
    time.sleep(max(0.0, back + 57 - time.time()))
    check("it stays up for most of a minute", "TimecodeJump" in firing() or "TimecodeLost" in firing(), firing())
    time.sleep(6)
    check("a minute after the jump that alert is over", "TimecodeJump" not in firing(), firing())
    kinds = [(n["rule"], n["kind"]) for n in alerts()["history"] if n["rule"].startswith("Timecode")]
    note("history: " + ", ".join("%s %s" % k for k in kinds))
    d.must("the source is taken away", "clock", "timecode", "off")
    time.sleep(2.2)
    check("without a source nothing is wrong and nothing is counted", not firing() and "timecode.jumps" not in counters(), firing())


try:
    main()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS ltc_alerts")
sys.exit(bool(show.FAILED))
