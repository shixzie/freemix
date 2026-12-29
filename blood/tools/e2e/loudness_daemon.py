"""See loudness_daemon.sh."""
import array, copy, glob, json, math, os, re, secrets, signal, socket, subprocess, sys, time, urllib.error, urllib.request

BIN, WORK, OPERATOR, VIEWER = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER"))
# Name, coder, rate, tone, amplitude. The last one has its peaks half way between its samples.
FILES = [("a.flac", "-c:a flac", 44100, 400, 0.2), ("b.mp3", "-c:a libmp3lame -b:a 320k", 48000, 500, 0.05), ("c.m4a", "-c:a aac -b:a 256k", 48000, 600, 0.4),
         ("d.wav", "-c:a pcm_s24le", 96000, 700, 0.1), ("e.flac", "-c:a flac", 48000, 12000, 0.9)]
ON_AIR, FIRST = 5.0, 50
CEILING = 0.5   # of the limiter, -6.02 dB


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % detail if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def call(port, path, body=None, token=VIEWER):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (port, path), data=None if body is None else json.dumps(body).encode(),
                               headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.loads(r.read() or b"null")


def take(port, number):
    for kind, body in (("preview", {"input": number}), ("cut", {})):
        at, was = time.monotonic(), call(port, "/api/status")["revision"]
        try:
            call(port, "/api/switch/" + kind, dict(body, idempotency_key="loud-" + secrets.token_hex(8)), OPERATOR)
        except urllib.error.HTTPError as e:
            if e.code != 409 or kind != "preview":   # a cut swaps the buses, so it may be there already
                # The answer gives no reason. One that came at once was refused, one after seconds waited in vain; and the
                # revision shows whether the command was carried out all the same.
                took, end = time.monotonic() - at, time.monotonic() + 5
                while (now := call(port, "/api/status")["revision"]) == was and time.monotonic() < end:
                    time.sleep(0.05)
                check("%s of input %d" % (kind, number), False, "%d %s after %.2f s, %s; revision %s before, %s now, %.2f s after the request"
                      % (e.code, e.read()[:200], took, dict(e.headers), was, now, time.monotonic() - at))


def ffmpeg(*words):
    r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", *words], capture_output=True, text=True)
    check("ffmpeg reads the take", r.returncode == 0, r.stderr[-300:] if r.returncode else "")
    return r.stderr


def judged(wav):
    """What FFmpeg's two meters say: integrated, range, true peak, sample peak."""
    text = ffmpeg("-nostats", "-i", wav, "-af", "ebur128=peak=true+sample:framelog=quiet", "-f", "null", "-")
    text = text[text.rindex("Summary:"):]
    get = lambda name, after="": float(re.search(re.escape(name) + r":\s+(-?[\d.]+)", text[text.index(after):] if after else text).group(1))
    text2 = ffmpeg("-nostats", "-i", wav, "-af", "loudnorm=print_format=json", "-f", "null", "-")
    norm = json.loads(text2[text2.rindex("{"):text2.rindex("}") + 1])
    return get("I"), get("LRA"), get("Peak", "True peak"), get("Peak", "Sample peak"), float(norm["input_i"]), float(norm["input_tp"])


def tone(x, hz):
    n = len(x)
    s, c = (sum(v * f(2 * math.pi * hz * i / 48000) for i, v in enumerate(x)) for f in (math.sin, math.cos))
    return 2 * math.hypot(s, c) / n


def one(name, files, limiter):
    bundle, record = "%s/%s.freemix" % (WORK, name), "%s/%s" % (WORK, name)
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets")
    os.makedirs(record)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    row = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    row["kind"] = "Color"
    for k, (file, coder, rate, hz, level) in enumerate(files):
        wave = "%g*sin(2*PI*%d*t%s)" % (level, hz, "+PI/4" if hz * 4 == rate else "")
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "aevalsrc='%s|%s':s=%d:d=60" % (wave, wave, rate), *coder.split(), "%s/assets/%s" % (bundle, file)], check=True)
        p["inputs"].append(dict(copy.deepcopy(row), id={"value": FIRST + k}, name=file, kind={"Media": {"asset_uri": "asset://" + file}}))
        p["input_audio_strips"].append(dict(copy.deepcopy(strip), input={"value": FIRST + k}))
    p["automix"].update(enabled=True, master_afv=True)   # only what is on air is heard
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
    if limiter:
        p["master_audio_dsp"]["limiter"] = {"enabled": True, "ceiling_millidb": round(20000 * math.log10(CEILING)), "release_us": 50000}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    s = socket.socket()
    s.bind(("127.0.0.1", 0))
    port = s.getsockname()[1]
    s.close()
    env = dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER)
    log = open(record + ".log", "w")
    d = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--port", str(port), "--native-media", "--record-program", record + "/take.mp4", "--record-wav", "--record-on-start"],
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    try:
        end = time.monotonic() + 60
        recorder = lambda: next((r for r in call(port, "/api/media/status")["destinations"] if r["kind"] == "recorder" and r.get("loudness") is not None), None)
        got = None
        while got is None and time.monotonic() < end and d.poll() is None:
            try:
                got = recorder()
            except OSError:
                pass
            time.sleep(0.2)
        check("%s: the daemon records" % name, got is not None, "" if got else open(record + ".log").read()[-600:])
        for k in range(len(files)):
            take(port, FIRST + k)
            time.sleep(ON_AIR)
        take(port, 1)
        time.sleep(5)   # silence is below every gate, so the numbers stay as they are
        ours = recorder()["loudness"]
    finally:
        d.send_signal(signal.SIGTERM)
        code = d.wait(30)
    check("%s: the daemon ends cleanly" % name, code == 0, code if code == 0 else open(record + ".log").read()[-900:])
    wavs = glob.glob(record + "/*.wav")
    check("%s: one take beside its picture" % name, len(wavs) == 1, wavs)
    ffmpeg("-v", "error", "-i", wavs[0], "-f", "f32le", "-ac", "2", "-ar", "48000", "-y", record + ".f32")
    with open(record + ".f32", "rb") as f:
        a = array.array("f", f.read())
    left = a[0::2]
    # The files in the order in which they were heard, a piece of 0.1 s at a time.
    heard, wrong = [], 0
    for at in range(0, len(left) - 4800, 4800):
        x = left[at:at + 4800]
        if max(map(abs, x)) < 0.001:
            continue
        levels = [tone(x, hz) for _, _, _, hz, _ in files]
        k = max(range(len(files)), key=lambda n: levels[n] / files[n][4])
        want = min(files[k][4], CEILING * math.sqrt(2)) if limiter else files[k][4]
        if not heard or heard[-1][0] != k:
            heard.append([k, 0])
        if abs(levels[k] - want) < 0.03 * want:
            heard[-1][1] += 1
        else:
            wrong += 1
    check("%s: every file is on air in its turn, at its level" % name, [k for k, _ in heard] == list(range(len(files))) and all(n >= 40 for _, n in heard) and wrong <= 2 * len(files) + 2,
          "%s, %d pieces at a join" % (", ".join("%s %d x 0.1 s" % (files[k][0], n) for k, n in heard), wrong))
    i, lra, peak, sample, i2, peak2 = judged(wavs[0])
    line = "daemon %.2f LUFS, %.2f LU, %.2f dBTP; ebur128 %.1f, %.1f, %.1f; loudnorm %.2f, %.2f dBTP; sample peak %.1f dBFS" % (
        ours["integrated_lufs"], ours["range_lu"], ours["max_true_peak_dbtp"], i, lra, peak, i2, peak2, sample)
    # `ebur128` prints one decimal.
    check("%s: the daemon's loudness is FFmpeg's" % name, abs(ours["integrated_lufs"] - i) <= 0.1 and abs(ours["integrated_lufs"] - i2) <= 0.1 and abs(ours["range_lu"] - lra) <= 0.3
          and abs(ours["max_true_peak_dbtp"] - peak) <= 0.3, line)
    return sample, peak


sample, peak = one("open", FILES, False)
check("the peak between the samples is seen: 0.9 is -0.9 dB", abs(peak + 0.9) < 0.3 and sample < peak - 2, "%.1f dBTP, %.1f dBFS" % (peak, sample))
sample, peak = one("limited", FILES, True)
# This limiter holds samples. What lies between them may be 3 dB higher, and the meter says so.
check("no sample is over the limiter's ceiling of -6.0 dB", sample <= -6.0 + 0.05, "%.1f dBFS, %.1f dBTP between them" % (sample, peak))
