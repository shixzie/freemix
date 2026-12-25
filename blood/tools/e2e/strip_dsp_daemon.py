"""See strip_dsp_daemon.sh."""
import array, copy, glob, json, math, os, signal, socket, subprocess, sys, time

BIN, WORK, OPERATOR, VIEWER = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER"))
RATE, FIRST = 48000, 50
band = lambda kind, hz, db: {"enabled": True, "kind": kind, "frequency_hz": hz, "gain_millidb": db * 1000, "q_milli": 1000}
flat = [("LowShelf", 100), ("Peak", 250), ("Peak", 1000), ("Peak", 4000), ("HighShelf", 10000)]
eq = lambda at, db: {"eq": {"enabled": True, "bands": [band(kind, hz, db if hz == at else 0) for kind, hz in flat]}}
gate = {"gate": {"enabled": True, "threshold_millidb": -30000, "range_millidb": 40000, "attack_us": 1000, "hold_us": 50000, "release_us": 100000}}
expander = {"expander": {"enabled": True, "threshold_millidb": -30000, "ratio_milli": 2000, "attack_us": 5000, "release_us": 100000, "range_millidb": 40000}}
compressor = {"compressor": {"enabled": True, "threshold_millidb": -30000, "ratio_milli": 4000, "attack_us": 10000, "release_us": 150000, "knee_millidb": 0, "makeup_millidb": 0}}
# What, processors, [(tone, level in, level out in dB, tolerance)]. Nothing else on Program has these tones.
# A second-order high-pass takes 10 log(1 + (corner / tone)^4). The compressor's envelope follows the wave, so a sine is
# taken for up to 2 dB less than its peak, but always the same: the ratio itself is exact.
STRIPS = [
    ("no processor", {}, [(3100, -20, -20, 0.1)]),
    ("a high-pass at 400 Hz", {"high_pass": {"enabled": True, "frequency_hz": 400}}, [(100, -20, -20 - 10 * math.log10(1 + 4 ** 4), 0.3), (5100, -20, -20, 0.1)]),
    ("6 dB more at 1 kHz", eq(1000, 6), [(1000, -26, -20, 0.1), (9100, -20, -20, 0.2)]),
    ("9 dB less at 250 Hz", eq(250, -9), [(250, -14, -23, 0.1), (7100, -20, -20, 0.2)]),
    ("a closed gate at -30 dB", gate, [(1300, -40, -80, 1.0)]),
    ("an open gate at -30 dB", gate, [(1500, -20, -20, 0.1)]),
    ("an expander 1:2 at -30 dB", expander, [(1700, -40, -50, 2.5)]),
    ("a compressor 4:1 at -30 dB", compressor, [(1900, -10, -25, 1.5)]),
    ("the same, 8 dB quieter", compressor, [(2300, -18, -27, 1.5)]),
    ("a limiter at -20 dB", {"limiter": {"enabled": True, "ceiling_millidb": -20000, "release_us": 50000}}, [(2700, -10, -20, 0.3)]),
]
BURST, DELAY_MS = 6300, 100


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % detail if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def level(x, hz):
    n = len(x)
    s, c = (sum(v * (1 - math.cos(2 * math.pi * i / n)) * f(2 * math.pi * hz * i / RATE) for i, v in enumerate(x)) for f in (math.sin, math.cos))
    return 20 * math.log10(max(2 * math.hypot(s, c) / n, 1e-9))


bundle = WORK + "/strips.freemix"
subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
os.makedirs(bundle + "/assets")
with open(bundle + "/project.json") as f:
    whole = json.load(f)
p = whole["project"]
row = next(i for i in p["inputs"] if i["id"]["value"] == 1)
strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
row["kind"] = "Color"


def add(number, name, kind, processors):
    p["inputs"].append(dict(copy.deepcopy(row), id={"value": number}, name=name, kind=kind))
    mine = copy.deepcopy(strip)
    mine["input"] = {"value": number}
    mine["state"].update(follow_video=False, muted=False)
    mine["state"]["sends"]["master"] = True
    for what, more in processors.items():
        mine["dsp"][what] = more
    p["input_audio_strips"].append(mine)


def file(name, wave):
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "aevalsrc='%s|%s':s=%d:d=60" % (wave, wave, RATE), "-c:a", "pcm_f32le", "%s/assets/%s" % (bundle, name)], check=True)


for k, (what, processors, tones) in enumerate(STRIPS):
    file("tone%d.wav" % k, "+".join("%.9f*sin(2*PI*%d*t)" % (10 ** (db / 20), hz) for hz, db, _, _ in tones))
    add(FIRST + k, what, {"Media": {"asset_uri": "asset://tone%d.wav" % k}}, processors)
# 20 ms in each half second, and once more through a second strip on the same source.
file("burst.wav", "0.1*sin(2*PI*%d*t)*lt(mod(t,0.5),0.02)" % BURST)
add(80, "Burst", {"Media": {"asset_uri": "asset://burst.wav"}}, {})
add(81, "Echo", {"Alias": {"target": {"value": 80}, "crop": None, "effects": [], "opacity": 255}}, {"delay": {"enabled": True, "delay_us": DELAY_MS * 1000}})
# One tone through two strips: alike they add up, and with the second one's polarity turned over nothing is left.
ALIKE, TURNED = 3700, 4300
for number, hz, turned in ((82, ALIKE, False), (84, TURNED, True)):
    file("pair%d.wav" % number, "0.05*sin(2*PI*%d*t)" % hz)
    add(number, "Pair %d" % number, {"Media": {"asset_uri": "asset://pair%d.wav" % number}}, {})
    add(number + 1, "Other half %d" % number, {"Alias": {"target": {"value": number}, "crop": None, "effects": [], "opacity": 255}}, {"invert_polarity": turned})
p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
with open(bundle + "/project.json", "w") as f:
    json.dump(whole, f)

s = socket.socket()
s.bind(("127.0.0.1", 0))
port = s.getsockname()[1]
s.close()
os.makedirs(WORK + "/out")
log = open(WORK + "/daemon.log", "w")
d = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--port", str(port), "--native-media", "--record-program", WORK + "/out/take.mp4", "--record-wav", "--record-on-start"],
                     stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER))
time.sleep(14)
check("the daemon runs", d.poll() is None, "" if d.poll() is None else open(WORK + "/daemon.log").read()[-900:])
d.send_signal(signal.SIGTERM)
check("the daemon ends cleanly", d.wait(30) == 0, d.returncode)
wavs = glob.glob(WORK + "/out/*.wav")
check("one take", len(wavs) == 1, wavs)
raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", wavs[0], "-map", "0:a:0", "-f", "f32le", "-ac", "2", "-ar", str(RATE), "-"], capture_output=True, check=True).stdout
left = array.array("f", raw)[0::2]
check("long enough", len(left) > 9 * RATE, "%.1f s" % (len(left) / RATE))
part = left[-4 * RATE:-3 * RATE]
found = {}
for what, _, tones in STRIPS:
    for hz, db, want, off in tones:
        found[hz] = level(part, hz)
        check("%s: %d Hz of %.1f dB comes out at %.1f dB" % (what, hz, db, want), abs(found[hz] - want) <= off, "%.2f dB" % found[hz])
check("8 dB more into the compressor are 2 dB more out of it", abs(found[1900] - found[2300] - 2) < 0.1, "%.2f dB" % (found[1900] - found[2300]))
both, none = level(part, ALIKE), level(part, TURNED)
one = 20 * math.log10(0.05)
check("two strips of one tone add up to 6 dB more", abs(both - one - 6.02) <= 0.1, "%.2f dB" % (both - one))
check("with the polarity of one turned over they cancel", none <= one - 60, "%.1f dB, one alone is %.1f dB" % (none, one))
# The bursts, in steps of a millisecond through a window of two.
piece = left[-4 * RATE:-1 * RATE]
strength = [math.hypot(sum(piece[a + i] * math.sin(2 * math.pi * BURST * i / RATE) for i in range(96)), sum(piece[a + i] * math.cos(2 * math.pi * BURST * i / RATE) for i in range(96))) / 48 for a in range(0, len(piece) - 96, 48)]
loud = [v > 0.05 for v in strength]
starts = [i for i in range(1, len(loud)) if loud[i] and not any(loud[max(0, i - 8):i])]
gaps = [b - a for a, b in zip(starts, starts[1:])]
right = len(gaps) >= 9 and all(abs(g - (DELAY_MS if (gaps[0] < 250) == (n % 2 == 0) else 500 - DELAY_MS)) <= 1 for n, g in enumerate(gaps))
check("a delay of %d ms: the second strip repeats each burst that much later" % DELAY_MS, right, gaps)
