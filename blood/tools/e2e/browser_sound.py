"""The cases of browser_sound.sh."""
import json, os, signal, struct, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *

LONG = int(os.environ.get("BROWSER_SOUND_SECONDS", "") or 62)
RATE = 48000


def clap(seconds):
    """White for the first tenth of each second, with a tone just as long"""
    path = WORK + "/clap.webm"
    subprocess.run(["ffmpeg", "-y", "-v", "error", "-f", "lavfi", "-i", "color=black:s=640x360:r=30:d=%d,drawbox=c=white:t=fill:enable='lt(mod(n,30),3)'" % seconds,
                    "-f", "lavfi", "-i", "aevalsrc='0.5*sin(2*PI*1000*t)*lt(mod(t,1),0.1)':s=48000:d=%d" % seconds,
                    "-c:v", "libvpx", "-deadline", "realtime", "-b:v", "2M", "-g", "30", "-c:a", "libopus", "-b:a", "128k", path], check=True)
    # A shorter one would start again within the measurement, with a pause at the seam.
    long = float(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", path], capture_output=True, text=True, check=True).stdout)
    if abs(long - seconds) > 0.5:
        sys.exit("FAIL the film is %.1f s long and not %d" % (long, seconds))
    with open(path, "rb") as f:
        return f.read()


def raw(path, *words):
    return subprocess.run(["ffmpeg", "-v", "error", "-i", path, *words, "-"], capture_output=True, check=True).stdout


def rises(values, high, low):
    """Where a signal goes above `high` after it was below `low`"""
    out, armed = [], False
    for i, v in enumerate(values):
        if armed and v > high:
            out.append(i)
            armed = False
        elif v < low:
            armed = True
    return out


def sync(path):
    """Milliseconds by which each tone comes after its flash in a recording, and both lists of times"""
    # One grey pixel for each picture, with its own time.
    light = raw(path, "-map", "0:v:0", "-vf", "scale=1:1:flags=area,format=gray", "-fps_mode", "passthrough", "-f", "rawvideo")
    stamps = [float(v.split(",")[0]) for v in subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0", path],
              capture_output=True, text=True, check=True).stdout.split() if v.strip(",")]
    stamps.sort()
    flashes = [stamps[i] for i in rises(light, 140, 60) if i < len(stamps)]
    sound = raw(path, "-map", "0:a:0", "-ac", "1", "-ar", str(RATE), "-f", "f32le")
    step = 48  # one millisecond
    v = struct.unpack("<%df" % (len(sound) // 4), sound)
    loud = [max(map(abs, v[i:i + step])) for i in range(0, len(v) - step, step)]
    top = max(loud, default=0)
    # A tone begins after at least 300 ms without one.
    tones, silent = [], 1000
    for i, x in enumerate(loud):
        if x > 0.3 * top and silent > 300:
            tones.append(i / 1000)
        silent = 0 if x > 0.3 * top else silent + 1
    offsets = []
    for f in flashes:
        near_ones = [t for t in tones if abs(t - f) < 0.45]
        if near_ones:
            offsets.append((min(near_ones, key=lambda t: abs(t - f)) - f) * 1000)
    return offsets, flashes, tones, top


PAGE = "<!doctype html><style>*{margin:0;background:#000}video{width:100vw;height:100vh;display:block}</style><video src=/clap.webm autoplay loop></video>"


def level(d, number):
    """Peak of an input before its fader, from the meters"""
    m = d.ask("/api/audio/meters") or {}
    return max([10 ** (r["peak_dbfs"] / 20) for r in m.get("inputs", []) if r["input"] == number], default=0)


def program(d):
    """Peak of what Program plays now"""
    m = d.ask("/api/audio/meters") or {}
    return max(m.get("program_peak_left", 0), m.get("program_peak_right", 0))


def order(d, method, number, **more):
    show, _ = d.agent("show.get", {})
    args = dict(more, input=str(number), project=show["project"], log=show["log"], revision=show["revision"], retryKey="sound-%d" % time.time_ns())
    return d.agent(method, args, "--project", show["project"], "--grant", "audio")


def foreign():
    """The loudest that the machine's own output plays in a second. 9 when it could not be listened to three times"""
    for _ in range(3):
        end = hears(pactl("get-default-sink") + ".monitor")
        time.sleep(1.5)
        got = end()
        if len(got) > 24000:
            return max(map(abs, got))
        print("  heard only %d samples of %s" % (len(got), pactl("get-default-sink")), flush=True)
    return 9


def case_none():
    """Without a sound server"""
    pages = Pages({"/hum": HUM})
    where = {3: pages.url("/hum")}
    os.environ.pop("XDG_RUNTIME_DIR", None)
    d = Daemon(bundle("mute", where), where, options="audio,private")
    try:
        check("without a sound server the page shows and says no_page_sound", d.live(3) and d.feed(3).get("fault") == "no_page_sound", d.feed(3))
        check("and Chromium is mute", "--mute-audio" in processes()[engine(3)[1]][4])
    finally:
        check("SIGTERM ends the daemon", d.stop() == 0)


def case_control():
    """The same film as an ordinary media input: what the recording and this judge add by themselves"""
    pages = Pages({"/calm": "<!doctype html><body style='background:#000'>"})
    path = bundle("control", {4: pages.url("/calm")})
    film = clap(40)
    os.makedirs(path + "/assets", exist_ok=True)
    with open(path + "/assets/clap.webm", "wb") as f:
        f.write(film)
    with open(path + "/project.json") as f:
        whole = json.load(f)
    for row in whole["project"]["inputs"]:
        if row["id"]["value"] == 3:
            row["kind"] = {"Media": {"asset_uri": "asset://clap.webm"}}
    with open(path + "/project.json", "w") as f:
        json.dump(whole, f)
    take = WORK + "/control.mp4"
    d = Daemon(path, {4: pages.url("/calm")}, "--record-program", take, options="private")
    try:
        until(lambda: d.feed(3).get("state") in ("playing", "buffering"), 15)
        d.do("/api/record/start")
        time.sleep(1)
        d.cut(3)
        time.sleep(25)
        d.do("/api/record/stop")
        state = d.feed(3)
        until(lambda: os.path.exists(take), 20)
        check("control: SIGTERM ends the daemon", d.stop() == 0)
    finally:
        d.stop(signal.SIGKILL, 5)
    time.sleep(1)
    offsets, flashes, tones, top = sync(whole_film(take))
    ranked = sorted(offsets)
    check("control: the film played", len(offsets) >= 15, (len(flashes), len(tones), state))
    if ranked:
        note("control_ms_median", "%.0f" % ranked[len(ranked) // 2])
        note("control_ms_range", "%.0f..%.0f" % (ranked[0], ranked[-1]))


def case_sync():
    pages = Pages({"/clap": PAGE, "/clap.webm": clap(LONG + 30)})
    where = {3: pages.url("/clap")}
    rate = int(os.environ.get("BROWSER_RATE", "") or 30)
    for turn in range(int(os.environ.get("BROWSER_SOUND_TURNS", "") or 3)):
        take = WORK + "/sync%d.mp4" % turn
        d = Daemon(bundle("sync%d" % turn, where, rate), where, "--record-program", take, options="audio,private")
        try:
            check("run %d: the page plays with its sound" % turn, d.live(3) and d.feed(3).get("fault") is None, d.feed(3))
            d.cut(3)
            time.sleep(3)
            d.do("/api/record/start")
            before = processes()
            begun = time.time()
            time.sleep(LONG)
            after, spent = processes(), time.time() - begun
            d.do("/api/record/stop")
            row = d.feed(3)
            helper = engine(3)
            until(lambda: os.path.exists(take), 20)
            check("run %d: SIGTERM ends the daemon" % turn, d.stop() == 0)
        finally:
            d.stop(signal.SIGKILL, 5)
        time.sleep(1)
        offsets, flashes, tones, top = sync(whole_film(take))
        ranked = sorted(offsets)
        median = ranked[len(ranked) // 2] if ranked else 999
        worst = max(offsets, key=abs) if offsets else 999
        gaps = [b - a for a, b in zip(tones, tones[1:])]
        for word, times in (("flash", flashes), ("tone", tones)):
            odd = ["%.3f+%.3f" % (a, b - a - 1) for a, b in zip(times, times[1:]) if abs(b - a - 1) > 0.02]
            note("sync%d_%s_steps" % (turn, word), ",".join(odd) or "none")
        note("sync%d_ms_median" % turn, "%.0f" % median)
        note("sync%d_ms_worst" % turn, "%.0f" % worst)
        note("sync%d_ms_range" % turn, "%.0f..%.0f" % (ranked[0], ranked[-1]) if ranked else "none")
        note("sync%d_underruns" % turn, row.get("underruns"))
        note("sync%d_cores" % turn, "%.2f" % (sum(after[p][1] - before[p][1] for p in below(after, helper[0]) if p in before) / spent))
        check("run %d: a flash and a tone each second" % turn, len(flashes) >= LONG - 3 and len(offsets) == len(flashes) and abs(len(tones) - len(flashes)) <= 1, (len(flashes), len(tones), len(offsets), top))
        check("run %d: no tone was lost or cut in two" % turn, all(0.9 < g < 1.1 for g in gaps), sorted(gaps)[:2] + sorted(gaps)[-2:])
        # EBU R37: sound at most 40 ms before its picture and 60 ms after it. One picture is 33 ms, so single ones may be further off.
        check("run %d: they come together" % turn, -40 <= median <= 60 and abs(worst) <= 90, (median, worst))


def case_mixer():
    pages = Pages({"/hum": HUM, "/hum2": HUM})
    where = {3: pages.url("/hum"), 4: pages.url("/hum2")}
    was = pactl("get-default-sink")
    d = Daemon(bundle("mixer", where), where, options="audio,interactive,private")
    try:
        check("two pages play", d.live(3) and d.live(4) and d.feed(3).get("fault") is None, (d.feed(3), d.feed(4)))
        d.cut(3)
        check("the page is heard at its own level", until(lambda: abs(level(d, 3) - 0.5) < 0.05, 10), level(d, 3))
        mine = [o for o in outputs() if o.startswith("freemix-page-")]
        check("each page has an output of its own", len(mine) == 2, outputs())
        check("none of them is where other programs play", not pactl("get-default-sink").startswith("freemix-page-") and not pactl("get-default-source").startswith("freemix-page-"), (was, pactl("get-default-sink"), pactl("get-default-source")))
        d.page(3, "mute", "on")
        check("mute silences the page", until(lambda: level(d, 3) < 0.001, 5), level(d, 3))
        other = subprocess.Popen(["ffmpeg", "-v", "error", "-re", "-f", "lavfi", "-i", "sine=f=700:r=48000:d=20,volume=6", "-ac", "2", "-f", "pulse", "other"], stdin=subprocess.DEVNULL)
        peaks = []
        for _ in range(30):
            peaks.append(level(d, 3))
            time.sleep(0.1)
        check("another program's sound does not come in", other.poll() is None and max(peaks) < 0.001, max(peaks))
        other.kill()
        d.page(3, "mute", "off")
        check("and unmute brings the page back", until(lambda: abs(level(d, 3) - 0.5) < 0.05, 5), level(d, 3))
        # Input 4 hums as well, on air or not.
        got, code = order(d, "mixer.mute", 4, muted=True)
        check("the other page is muted at the desk", code == 0 and until(lambda: abs(program(d) - 0.5) < 0.05, 5), (code, program(d)))
        # The desk's own fader and mute, as for any input: heard in Program's file or not at all.
        full = until(lambda: program(d) > 0.1 and program(d), 5) or program(d)
        got, code = order(d, "mixer.gain", 3, gain_millidb=-20000)
        check("the input's fader turns it down by 20 dB", code == 0 and until(lambda: 0.05 < program(d) / max(full, 1e-9) < 0.2, 5), (code, got if code else "", full, program(d)))
        got, code = order(d, "mixer.mute", 3, muted=True)
        check("the input's mute silences it on Program", code == 0 and until(lambda: 0 <= program(d) < 0.001, 5), (code, got if code else "", program(d)))

        # A killed helper leaves its outputs behind; the next one removes them.
        old = [o for o in outputs() if o.startswith("freemix-") and "-%d-" % engine(3)[0] in o]
        os.kill(engine(3)[0], signal.SIGKILL)
        check("a killed helper's outputs are gone once the page is back", until(lambda: d.feed(3).get("reconnects") and d.live(3) and not [o for o in old if o in outputs()], 20) and len(old) == 2, (old, outputs()))
        # The output alone goes: the page plays on, silent, and into no other output.
        helper = engine(3)[0]
        module = [r.split("\t")[0] for r in pactl("list", "short", "modules").splitlines() if "sink_name=freemix-page-%d-" % helper in r][0]
        pactl("unload-module", module)
        lost = until(lambda: d.feed(3).get("fault") == "page_sound_lost", 10)
        check("a lost output: the same page run plays on", d.feed(3).get("state") == "playing" and engine(3)[0] == helper, d.feed(3))
        loudest = foreign()
        if os.environ.get("BROWSER_SOUND_SERVER") == "pulseaudio":
            # PulseAudio moves both streams to the first output, and neither Chromium nor parec can forbid it.
            print("KNOWN LIMIT with PulseAudio: an output removed by hand gives said=%s, %.3f on the machine's own output" % (bool(lost), loudest))
        else:
            check("a lost output: page_sound_lost", lost, d.feed(3))
            check("its sound goes to no other output", loudest < 0.001, loudest)
        check("SIGTERM ends the daemon", d.stop() == 0)
        check("no output is left", until(lambda: not [o for o in outputs() if o.startswith("freemix-")], 5), outputs())
        check("the default is what it was", until(lambda: pactl("get-default-sink") == was, 5), (was, pactl("get-default-sink")))
    except Exception:
        print(d.text()[-2000:])
        raise
    finally:
        d.stop(signal.SIGKILL, 5)


PULSING = HUM.replace("o.start()", "o.start();let n=0;setInterval(()=>{document.body.style.background=['#0000ff','#00ff00'][n++%2]},300)")


def moves(d, seconds):
    """Changes of Program's colour in that time"""
    seen, end = [], time.time() + seconds
    while time.time() < end:
        p = d.pixel(900, 500)
        now = p and near(p, (0, 0, 255), 60)
        if p and (not seen or seen[-1] != now):
            seen.append(now)
        time.sleep(0.02)
    return len(seen) - 1


def children():
    return [r[4][:90] for r in processes().values() if r[4].split(" ")[0].rsplit("/", 1)[-1] in ("parec", "pactl", "freemix-browser") or STATE in r[4]]


def case_stall():
    """A sound server that stands still, starts late or goes away takes the sound and nothing else"""
    pages = Pages({"/pulse": PULSING})
    where = {3: pages.url("/pulse")}
    server = next(p for p in running if p.args[0] in ("pipewire-pulse", "pulseaudio"))
    path = bundle("stall", where)
    d = Daemon(path, where, options="audio,private")
    try:
        check("a moving page with sound is on Program", d.live(3) and (d.cut(3) or True) and until(lambda: level(d, 3) > 0.4, 10) and moves(d, 3) >= 6, level(d, 3))
        helper = engine(3)[0]
        os.kill(server.pid, signal.SIGSTOP)
        begun = time.time()
        check("sound server stopped: the input says page_sound_lost", until(lambda: d.feed(3).get("fault") == "page_sound_lost", 10, 0.02), d.feed(3))
        note("sound_lost_s", "%.1f" % (time.time() - begun))
        count = moves(d, 6)
        note("moves_in_6_s_while_stopped", count)
        check("the pictures go on without a new start", count >= 14 and d.feed(3).get("state") == "playing" and engine(3)[0] == helper, (count, d.feed(3)))
        os.kill(server.pid, signal.SIGCONT)
        check("it runs again: the sound is back in the same page run", until(lambda: d.feed(3).get("fault") is None and level(d, 3) > 0.4, 10) and engine(3)[0] == helper, (d.feed(3), level(d, 3)))
        # The daemon dies while the server stands still: nobody could write to a broken pipe and notice.
        os.kill(server.pid, signal.SIGSTOP)
        time.sleep(1)
        d.stop(signal.SIGKILL)
        begun = time.time()
        check("daemon killed with the server stopped: neither reader, helper nor Chromium is left", until(lambda: not children(), 10), children())
        note("all_gone_s", "%.1f" % (time.time() - begun))
        # A new daemon, and the server still stands still.
        begun = time.time()
        d = Daemon(path, where, options="audio,private")
        check("a page starts beside a stopped sound server, without sound", d.live(3) and d.feed(3).get("fault") == "no_page_sound", d.feed(3))
        note("start_beside_stopped_server_s", "%.1f" % (time.time() - begun))
        os.kill(server.pid, signal.SIGCONT)
        check("SIGTERM ends the daemon", d.stop() == 0)
        # The server ends and another one starts: an operator's reload brings the sound back.
        d = Daemon(path, where, options="audio,interactive,private")
        check("the page has sound", d.live(3) and until(lambda: d.feed(3).get("fault") is None, 10), d.feed(3))
        server.kill()
        server.wait()
        check("sound server killed: page_sound_lost, and the page plays on", until(lambda: d.feed(3).get("fault") == "page_sound_lost", 10) and d.feed(3).get("state") == "playing" and d.feed(3).get("reconnects") == 0, d.feed(3))
        running[running.index(server)] = subprocess.Popen(server.args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        until(lambda: "Server Name" in pactl("info"), 10)
        d.page(3, "reload")
        check("reload brings the sound back", until(lambda: d.live(3) and d.feed(3).get("fault") is None and level(d, 3) > 0.4, 20), (d.feed(3), level(d, 3)))
        check("SIGTERM ends the daemon", d.stop() == 0)
    finally:
        try:
            os.kill(server.pid, signal.SIGCONT)
        except OSError:
            pass
        d.stop(signal.SIGKILL, 5)


begin = time.time()
cases = os.environ.get("BROWSER_CASES", "").split() or ["none", "mixer", "stall", "control", "sync"]
if "none" in cases:
    case_none()
running = session()
for name in cases:
    if name != "none":
        globals()["case_" + name]()
for p in reversed(running):
    p.terminate()
note("seconds", "%d" % (time.time() - begin))
finish()
