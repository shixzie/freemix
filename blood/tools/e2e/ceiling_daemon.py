"""See ceiling_daemon.sh."""
import array, glob, json, math, os, random, re, signal, socket, subprocess, sys, time, urllib.request, wave

BIN, WORK, OPERATOR, VIEWER = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER"))
RATE, PART = 48000, 3


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % detail if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def hostile(rnd):
    n, low = RATE * PART, 0.0
    noise = []
    for _ in range(n):
        low += (rnd.uniform(-1, 1) - low) * 0.25
        noise.append(max(-1.0, min(1.0, low * 8)))
    f = rnd.uniform(300, 4000)
    return [
        ("a tone at a quarter of the rate, 45 degrees off", [0.99 * math.sin(math.pi / 2 * i + math.pi / 4) for i in range(n)]),
        ("a square wave of 997 Hz", [1.0 if i * 997 / RATE % 1 < 0.5 else -1.0 for i in range(n)]),
        ("a square wave of %.1f Hz" % f, [1.0 if i * f / RATE % 1 < 0.5 else -1.0 for i in range(n)]),
        ("clipped noise", noise),
        ("random samples at full scale", [rnd.choice((-1.0, 1.0)) for _ in range(n)]),
        ("a tone of 19.9 kHz", [math.sin(2 * math.pi * 19900 * i / RATE) for i in range(n)]),
    ]


def samples(path, track):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:%d" % track, "-f", "f32le", "-ac", "2", "-"], capture_output=True, check=True).stdout
    return array.array("f", raw)[0::2]


def peak(path, track=0):
    """The highest true peak that FFmpeg finds, in dBTP."""
    r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-i", path, "-map", "0:a:%d" % track, "-af", "ebur128=peak=true:metadata=1,ametadata=print:file=-", "-f", "null", "-"], capture_output=True, text=True)
    found = [float(v) for v in re.findall(r"true_peaks_ch\d=([\d.]+)", r.stdout)]
    check("FFmpeg reads %s" % os.path.basename(path), r.returncode == 0 and found, r.stderr[-300:] if not found else "")
    return 20 * math.log10(max(found))


def get(port, token, path):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (port, path), headers={"Authorization": "Bearer " + token})
    return json.load(urllib.request.urlopen(q, timeout=10))


def run(name, sounds, limit=None, forget=False, file="take.mp4", more=(), stall=0):
    """Records and streams all sounds once. `limit` sets both outputs, `forget` makes it a project of an earlier version.
    `stall` holds the daemon for so many seconds in the first sound, so that the show skips ticks."""
    root = "%s/%s" % (WORK, name)
    os.makedirs(root + "/out")
    show = root + "/show.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(show + "/assets")
    x = array.array("h")
    for _, part in sounds:
        for v in part:
            s = max(-32768, min(32767, round(v * 32767)))
            x.append(s)
            x.append(s)
        x.extend([0] * RATE)
    with wave.open(show + "/assets/hostile.wav", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(RATE); w.writeframes(x.tobytes())
    with open(show + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    check("%s: a new show has a ceiling for streams, recordings, replay clips and both sound devices" % name, len(p.get("output_ceilings", [])) == 5, p.get("output_ceilings"))
    if forget:
        del p["output_ceilings"]
    one = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    one["kind"] = {"Media": {"asset_uri": "asset://hostile.wav"}}
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
    p["stream_targets"] = [{"id": 1, "name": "Disk", "protocol": "Hls", "endpoint": "hls://%s/out/hls" % root, "output": {"value": 1}, "startup": "ReconcileDesiredState", "running": True}]
    with open(show + "/project.json", "w") as f:
        json.dump(whole, f)
    if limit is not None:
        for kind in ("recording:1", "stream"):
            r = subprocess.run([BIN + "/freemix-cli", "output-ceiling", show, kind, str(limit)], capture_output=True, text=True)
            check("%s: output-ceiling %s %s" % (name, kind, limit), r.returncode == 0, r.stderr.strip()[-200:])
    s = socket.socket(); s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]; s.close()
    log = open(root + "/log", "w")
    d = subprocess.Popen([BIN + "/freemixd", "serve", show, "--port", str(port), "--native-media", "--allow-stream", "1", "--record-program", root + "/out/" + file, "--record-wav", "--record-on-start", *more],
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER))
    seconds = len(sounds) * (PART + 1)
    end = time.time() + 60
    state = None
    try:
        while time.time() < end:
            time.sleep(0.5)
            if d.poll() is not None:
                break
            try:
                state = get(port, OPERATOR, "/api/media/status")
            except OSError:
                continue
            row = next((o for o in state["destinations"] if o["kind"] == "recorder"), None)
            if stall and row and row["samples"] > RATE:
                d.send_signal(signal.SIGSTOP)
                time.sleep(stall)
                d.send_signal(signal.SIGCONT)
                stall = 0
            if row and row["samples"] > (seconds + 2) * RATE:
                break
        check("%s: the daemon plays all of it" % name, d.poll() is None and state is not None and row and row["samples"] > seconds * RATE, open(root + "/log").read()[-600:] if d.poll() is not None else "")
        state = row
        # A finished file with a ceiling is read once more.
        q = urllib.request.Request("http://127.0.0.1:%d/api/record/stop" % port, b"{}", {"Authorization": "Bearer " + OPERATOR, "Content-Type": "application/json"})
        urllib.request.urlopen(q, timeout=10).read()
        end, state["decoded"] = time.time() + (4 if forget else 60), None
        while time.time() < end and not state["decoded"]:
            time.sleep(0.5)
            state["decoded"] = next(o for o in get(port, OPERATOR, "/api/media/status")["destinations"] if o["kind"] == "recorder").get("decoded")
    finally:
        if d.poll() is None:
            d.send_signal(signal.SIGTERM)
    code = d.wait(40)
    check("%s: the daemon ends cleanly" % name, code == 0, "" if code == 0 else "%d %s" % (code, open(root + "/log").read()[-900:]))
    wavs = glob.glob(root + "/out/*.wav")
    check("%s: one take" % name, len(wavs) == 1, wavs)
    lists = glob.glob(root + "/out/hls/**/*.m3u8", recursive=True)
    check("%s: one stream" % name, len(lists) >= 1, os.listdir(root + "/out"))
    return state, wavs[0], glob.glob(root + "/out/take*" + file[-4:])[0], lists[0]


for n in range(1, int(os.environ.get("FM_RUNS", "3")) + 1):
    print("--- run %d" % n)
    sounds = hostile(random.Random(n))
    for name, limit, ceiling in (("new-%d" % n, None, -1.0), ("low-%d" % n, -6, -6.0)):
        row, wav, mp4, hls = run(name, sounds, limit)
        check("%s: the daemon says its ceiling" % name, row.get("ceiling_millidb") == ceiling * 1000, row.get("ceiling_millidb"))
        found = peak(wav)
        check("%s: no true peak of the recording over %.1f dBTP" % (name, ceiling), found <= ceiling + 0.1, "%.2f dBTP" % found)
        check("%s: and the limiter was at work, not the volume" % name, found > ceiling - 0.3, "%.2f dBTP" % found)
        says = row["loudness"]["max_true_peak_dbtp"]
        check("%s: the daemon's own meter agrees" % name, abs(says - found) <= 0.15, "%.2f and %.2f dBTP" % (says, found))
        after = peak(mp4)
        print("info %s: after AAC the peaks are %.2f dBTP in the MP4 and %.2f dBTP in the stream" % (name, after, peak(hls)))
        told = row["decoded"]
        check("%s: the daemon reads the finished MP4 again and finds the same peak" % name, told and told["files"] == 1 and told["unread"] == 0 and abs(told["highest_dbtp"] - after) <= 0.1, told)
        check("%s: and says whether it is over the ceiling" % name, told["over"] == (after > ceiling + 0.15), "%s over, %.2f dBTP" % (told["over"], after))
    row, wav, _, _ = run("old-%d" % n, sounds, forget=True)
    found = peak(wav)
    check("old-%d: a project without the setting sounds as before, with no limiter" % n, found > 1.0 and "ceiling_millidb" not in row, "%.2f dBTP" % found)
    check("old-%d: and its recording is not read again" % n, not row["decoded"], row["decoded"])
# The file gets silence for the ticks that a held daemon skips, and its own meter has to hear that too.
tone = [("a long tone at a quarter of the rate", [0.99 * math.sin(math.pi / 2 * i + math.pi / 4) for i in range(RATE * 12)])]
row, wav, _, _ = run("gap", tone, -6, stall=1)
check("gap: the recorder put silence in for skipped ticks", row["silent"] >= 10, "%d silent, %d missing" % (row["silent"], row["missing"]))
found, says = peak(wav), row["loudness"]["max_true_peak_dbtp"]
check("gap: no true peak of the recording over -6.0 dBTP", found <= -5.9, "%.2f dBTP" % found)
check("gap: the daemon's own meter agrees after it", abs(says - found) <= 0.15, "%.2f and %.2f dBTP" % (says, found))
TITLE = "M\u00fcller, clean"
_, wav, mkv, _ = run("tracks", sounds, file="take.mkv", more=("--record-track", TITLE + "=strip:1", "--record-track-codec", "pcm", "--allow-record-strip", "1"))
rows = json.loads(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a", "-show_entries", "stream=channels:stream_tags=title", "-of", "json", mkv], capture_output=True, check=True).stdout)["streams"]
check("tracks: the file names its extra track", len(rows) == 2 and rows[1].get("tags", {}).get("title") == TITLE, [r.get("tags") for r in rows])
mix, clean = peak(wav), peak(mkv, 1)
check("tracks: the mix is under the ceiling and the strip's own track is left as it was", mix <= -0.9 and clean > 1.0, "%.2f and %.2f dBTP" % (mix, clean))
a, b = samples(wav, 0), samples(mkv, 1)
quiet = [i for i in range(RATE, min(len(a), len(b)) - 1) if a[i] == 0 and a[i + 1] != 0 and not any(a[i - 4800:i])][:4]
starts = [next(k for k in range(i - 2000, i + 2000) if b[k] != 0) - (i + 1) for i in quiet]
check("tracks: both begin each sound at the same sample", len(starts) >= 3 and set(starts) == {0}, starts)
print("PASS ceiling_daemon")
