"""The story behind mute_daemon.sh.

Input 3 carries the tone that is muted, input 4 a marker, input 5 a neighbour that is never touched, and input 6 is
in a muted group. Right after the receipt of each change of input 3 the marker is changed as well. All of them are
tracks of one file, so the file itself says that a change was in the sound no later than whatever could be asked
for after its receipt."""
import base64, faulthandler, random, struct
import numpy as np
from rtc_lib import *
from program_film import whole_film

MUTES, SEED = int(sys.argv[1]), int(sys.argv[2])
RATE, FADE, BLOCK = 48000, 240, 1920        # 5 ms, and one picture at 25 a second
TONE, MARK, NEXT = 1000, 1500, 750
LEVEL = 0.25
FLOOR = 10 ** (-90 / 20)
FAILED = []
with open("pkgs/protocol/version.blood") as f:
    text = f.read()
VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text).group(1)) for k in ("major", "minor")}

EARS = """(()=>{const c=globalThis.__ctx=new AudioContext({sampleRate:48000});
const n=c.createMediaStreamSource(new MediaStream([__peers.at(-1).getReceivers().find(r=>r.track.kind==='audio').track]));
const p=c.createScriptProcessor(4096,1,1);globalThis.__heard=[];p.onaudioprocess=e=>{__heard.push(new Float32Array(e.inputBuffer.getChannelData(0)));};
n.connect(p);p.connect(c.destination);
globalThis.__give=(from)=>{const some=__heard.slice(from,from+40);const all=new Uint8Array(some.length*16384);some.forEach((b,i)=>all.set(new Uint8Array(b.buffer),i*16384));
  let s='';for(let i=0;i<all.length;i+=8192)s+=String.fromCharCode(...all.subarray(i,i+8192));return btoa(s);};
return c.sampleRate;})()"""


# The Opus packets as they arrive, before the browser's own buffer and player: what the daemon sent.
# Chromium takes such a tap only while the track is being made.
WIRE = """if(globalThis.RTCPeerConnection){globalThis.__wire=[];globalThis.__steps=[];const Plain=RTCPeerConnection;
const tap=(r)=>{try{const w=new Worker(URL.createObjectURL(new Blob(["postMessage('worker runs');onrtctransform=e=>{postMessage('transform');const t=e.transformer;t.readable.pipeThrough(new TransformStream({transform(f,c){postMessage([f.getMetadata().rtpTimestamp??f.timestamp,new Uint8Array(f.data.slice(0))]);c.enqueue(f);}})).pipeTo(t.writable).catch(x=>postMessage('pipe: '+x));}"],{type:'text/javascript'})));
  w.onmessage=e=>(typeof e.data==='string'?__steps:__wire).push(e.data);w.onerror=e=>__steps.push('worker: '+e.message);r.transform=new RTCRtpScriptTransform(w);__steps.push('set');}catch(e){__steps.push(String(e));}};
globalThis.RTCPeerConnection=class extends Plain{addTransceiver(kind,...a){const made=super.addTransceiver(kind,...a);if(kind==='audio')tap(made.receiver);return made;}};
globalThis.__packets=(from)=>JSON.stringify(__wire.slice(from,from+1000).map(([t,d])=>[t,btoa(String.fromCharCode(...d))]));}"""


def ogg(path, packets):
    """Opus packets as a file that FFmpeg reads."""
    table = []
    for n in range(256):
        r = n << 24
        for _ in range(8):
            r = (r << 1 ^ (0x04C11DB7 if r & 0x80000000 else 0)) & 0xFFFFFFFF
        table.append(r)

    def page(n, granule, kind, body):
        lace = bytes([255] * (len(body) // 255) + [len(body) % 255])
        head = lambda crc: b"OggS\0" + bytes([kind]) + struct.pack("<QIII", granule, 7, n, crc) + bytes([len(lace)]) + lace
        crc = 0
        for b in head(0) + body:
            crc = (crc << 8 & 0xFFFFFFFF) ^ table[crc >> 24 ^ b]
        return head(crc) + body
    with open(path, "wb") as f:
        f.write(page(0, 0, 2, b"OpusHead\1\2" + struct.pack("<HIhB", 0, RATE, 0, 0)))
        f.write(page(1, 0, 0, b"OpusTags" + struct.pack("<I", 4) + b"test" + struct.pack("<I", 0)))
        for i, body in enumerate(packets):
            f.write(page(i + 2, (i + 1) * 960, 4 if i == len(packets) - 1 else 0, body))


def judge(name, good, detail=""):
    print("%s %s%s" % ("PASS" if good else "FAIL", name, " | %s" % detail if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


class Show(Studio):
    def shape(self, p):
        super().shape(p)
        folder = self.bundle + "/assets/clips"
        os.makedirs(folder, exist_ok=True)
        row = next(r for r in p["inputs"] if r["id"]["value"] == 1)
        row["kind"] = "Color"
        strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
        seconds = MUTES * 2 * 0.9 + 120
        for number, hz in ((3, TONE), (4, MARK), (5, NEXT), (6, TONE)):
            ffmpeg("-f", "lavfi", "-i", "color=gray:s=320x180:r=5:d=%d" % seconds, "-f", "lavfi", "-i", "aevalsrc='%f*sin(2*PI*%d*t)|%f*sin(2*PI*%d*t)':s=48000:d=%d" % (LEVEL, hz, LEVEL, hz, seconds),
                   "-ac", "2", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "pcm_f32le", "%s/tone%d.mov" % (folder, number))
            r, s = json.loads(json.dumps(row)), json.loads(json.dumps(strip))
            r.update(id={"value": number}, name="Tone %d" % number, kind={"Media": {"asset_uri": "asset://clips/tone%d.mov" % number}})
            s.update(input={"value": number})
            state = s["state"]
            state.update(follow_video=False, muted=False)
            state["sends"]["master"] = number in (3, 6)
            for aux, tap, inputs in ((0, "PreFader", (3,)), (1, "PostFader", (3, 5)), (2, "PostFader", (4,))):
                state["sends"]["aux"][aux].update(enabled=number in inputs, tap=tap)
            s["group"] = 2 if number == 6 else None
            p["inputs"] = [x for x in p["inputs"] if x["id"]["value"] != number] + [r]
            p["input_audio_strips"] = [x for x in p["input_audio_strips"] if x["input"]["value"] != number] + [s]
        p["audio_groups"]["groups"][1]["muted"] = True
        p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
        p["audio_patch"] = {"channels": 2, "routes": [{"bus": 1, "side": "Left", "channel": 0, "gain_millidb": 0}, {"bus": 1, "side": "Right", "channel": 1, "gain_millidb": 0}]}
        p["stream_targets"] = [{"id": 6, "name": "Away", "protocol": "Srt", "endpoint": "srt://127.0.0.1:%d" % self.away, "backup_endpoint": None, "key": "mute",
                                "output": p["outputs"][0]["id"], "startup": "Stopped", "running": False, "video_bitrate_kbps": 1000, "reconnect_delay_ms": 200,
                                "reconnect_attempts": 200, "srt_latency_ms": 120}]


class Desk:
    """A control session that sends one change at a time and waits for its receipt."""
    def __init__(self, studio):
        self.s = socket.create_connection(("127.0.0.1", studio.control), 10)
        self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.f, self.n, self.took = self.s.makefile("rb"), 0, []
        self.s.sendall(("Bearer %s\n" % studio.keys["OPERATOR"]).encode())
        self.say("Handshake", {"protocol": VERSION, "build": "0.1.0", "client_type": "Studio", "desired_role": "Operator", "resume_cursor": None})

    def say(self, kind, body):
        self.s.sendall((json.dumps({"Client": {"0": {kind: {"0": body}}}}, separators=(",", ":")) + "\n").encode())

    def mute(self, number, on):
        self.n += 1
        name, asked = "mute-%d" % self.n, time.monotonic()
        self.say("Command", {"protocol": VERSION, "id": name, "idempotency_key": name, "expected_revision": None, "deadline_ms": None,
                             "payload": {"Mixer": {"operation": {"Strip": {"input": number, "change": {"Mute": {"muted": on}}}}}}})
        while True:
            line = self.f.readline()
            if not line:
                raise Failed("the control session ended")
            if time.monotonic() - asked > 10:
                raise Failed("no receipt within 10 s")
            said = json.loads(line)
            if said.get("kind") == "command_result":
                if name not in line.decode():
                    continue
                if "accepted" not in json.dumps(said["result"]).lower():
                    raise Failed("refused: " + json.dumps(said)[:300])
                self.took.append(time.monotonic() - asked)
                return
            said = said.get("Server", {}).get("0", {})
            if "Error" in said:
                raise Failed("refused: " + json.dumps(said)[:300])
            if "Heartbeat" in said:
                beat = said["Heartbeat"]["0"]
                self.say("HeartbeatAcknowledgement", {"server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.monotonic() * 1000)})


def samples(path, track, channels=2):
    got = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:%d" % track, "-f", "f32le", "-ac", str(channels), "-ar", str(RATE), "-"], capture_output=True).stdout
    return np.frombuffer(got, np.float32).reshape(-1, channels).astype(np.float64)[:, 0]


def ends(quiet, least):
    """[begin, end) of each stretch of at least `least` that is true."""
    edge = np.flatnonzero(np.diff(np.concatenate(([0], quiet.astype(np.int8), [0]))))
    return [(a, b) for a, b in zip(edge[::2], edge[1::2]) if b - a >= least]


def fitted(x, begin, end, hz, at):
    """The tone of x[begin:end], carried on to the samples `at`."""
    base = lambda n: np.stack([np.sin(2 * np.pi * hz * n / RATE), np.cos(2 * np.pi * hz * n / RATE)], 1)
    got, *_ = np.linalg.lstsq(base(np.arange(begin, end)), x[begin:end], rcond=None)
    return base(at) @ got, float(np.hypot(*got))


def edges(x, hz):
    """For each mute of an exact track: (first sample that leaves the tone, first of silence, its end, first sample
    back at the full tone, steepest change of gain in one sample as a multiple of the fade's). A silence without the tone
    on both sides cannot be measured: it is reported and left out, so the count of mutes comes out wrong."""
    out = []
    for a, b in ends(x == 0, 1500):
        if a < 3000 or b + 3000 > len(x):
            continue
        if min(np.abs(x[a - 1300:a - 340]).max(), np.abs(x[b + 340:b + 1300]).max()) < LEVEL / 2:
            print("  NOTE a silence of %.0f ms at %.2f s has no tone beside it" % ((b - a) * 1000 / RATE, a / RATE), flush=True)
            continue
        row = []
        for begin, end, span in ((a - 1300, a - 340, np.arange(a - 340, a + 60)), (b + 340, b + 1300, np.arange(b - 60, b + 340))):
            tone, level = fitted(x, begin, end, hz, span)
            off = span[np.abs(x[span] - tone) > level * 1e-3]
            loud = np.abs(tone) > level / 2
            gain, where = x[span][loud] / tone[loud], span[loud]
            row.append((off, float(np.max(np.abs(np.diff(gain)) / np.diff(where))) * FADE, level))
        (out_off, out_steep, level), (in_off, in_steep, again) = row
        out.append((out_off[0], a, b, in_off[-1] + 1, max(out_steep, in_steep), level, again))
    return out


def broken_silence():
    """One whole mute, and one with three samples of sound in its middle. That one used to end the script."""
    n = np.arange(6 * RATE)
    x = LEVEL * np.sin(2 * np.pi * TONE * n / RATE + 0.3)
    for a, b in ((2 * RATE, 2 * RATE + 10000), (4 * RATE, 4 * RATE + 10000)):
        x[a - FADE:a] *= np.linspace(1, 0, FADE)
        x[b:b + FADE] *= np.linspace(0, 1, FADE)
        x[a:b] = 0
    whole = len(edges(x, TONE))
    x[4 * RATE + 5000:4 * RATE + 5003] = 0.01
    broken = len(edges(x, TONE))
    judge("made sound: a broken silence is reported and does not count as a mute", (whole, broken) == (2, 1), "%d and %d" % (whole, broken))


def exact(name, x, hz):
    rows = edges(x, hz)
    judge("%s: %d times silent, every sample exactly zero" % (name, MUTES), len(rows) == MUTES, len(rows))
    if not rows:
        return rows
    longest = max(max(r[1] - r[0], r[3] - r[2]) for r in rows)
    judge("%s: out and back within 5 ms" % name, longest <= FADE + 1, "%d samples at most" % longest)
    steep = max(r[4] for r in rows)
    judge("%s: no step is larger than the fade's" % name, steep <= 1.05, "%.3f of it at most" % steep)
    apart = max(abs(r[5] - LEVEL) + abs(r[6] - LEVEL) for r in rows)
    judge("%s: the level before and after is the same" % name, apart < 1e-3, "%.6f apart at most" % apart)
    return rows


def coded(name, x, hz, limit_ms=5 + 1000 * BLOCK / RATE, gaps=True):
    """An output that went through a codec or a device: the same in windows of a millisecond."""
    hop = RATE // 1000
    peak = np.abs(x[:len(x) // hop * hop]).reshape(-1, hop).max(1)
    full = float(np.median(peak[peak > LEVEL / 4])) if (peak > LEVEL / 4).any() else 0.0
    if not full:
        return judge(name + ": the tone is there", False)
    falls = [n for n in range(1, len(peak)) if peak[n] < full / 2 <= peak[n - 1]]
    rises = [n for n in range(1, len(peak)) if peak[n - 1] < full / 2 <= peak[n]]
    slow, loudest, steep, seen, others = 0, 0.0, 0.0, 0, []
    bound = full * (2 * np.pi * hz / RATE + 1 / FADE)
    for down in falls:
        up = next((r for r in rises if r > down), None)
        if up is None or down < 100 or up + 100 > len(peak):
            continue
        # The shortest mute lasts 180 ms. Anything shorter is no mute, and is said.
        if up - down < 140:
            others.append("%d ms at %.2f s" % (up - down, down / 1000))
            continue
        seen += 1
        left = down
        while left > down - 60 and peak[left - 1] < 0.98 * full:
            left -= 1
        over = [n for n in range(left, up - int(limit_ms) - 1) if peak[n] > FLOOR]
        slow = max(slow, over[-1] + 1 - left if over else 0)
        rest = peak[left + int(limit_ms):up - int(limit_ms)]
        loudest = max(loudest, float(rest.max()) if len(rest) else 0.0)
        for at in (left, up):
            steep = max(steep, float(np.abs(np.diff(x[(at - 20) * hop:(at + 60) * hop])).max()) / bound)
    judge("%s: %d mutes are in it" % (name, MUTES), seen == MUTES, seen)
    if gaps:
        judge("%s: the tone has no other gap" % name, not others, "; ".join(others[:8]))
    else:   # The browser's player is not FreeMix. Its gaps are said, and the same sound is judged as it was sent.
        print("  %s %s: %d other gaps %s" % ("NOTE" if others else "info", name, len(others), "; ".join(others[:8])), flush=True)
    judge("%s: below -90 dBFS from %d ms after the tone begins to fall" % (name, limit_ms), slow <= limit_ms, "%d ms at most, then %.1f dBFS at most" % (slow, 20 * math.log10(max(loudest, 1e-9))))
    judge("%s: no click" % name, steep <= 1.15, "steepest step %.2f of what the tone and the fade make" % steep)


def state(studio, number):
    return next((l for l in studio.cli("mixer", "show", number).splitlines() if "mute=" in l), "")


def main(held):
    faulthandler.dump_traceback_later(60 + 3 * MUTES, exit=True)
    eyes, mouth = "%s/eyes.y4m" % WORK, "%s/mouth.wav" % WORK
    camera(eyes, "red", "blue")
    voice(mouth, 620)
    Show.away = free_port(socket.SOCK_DGRAM)
    away = "%s/away.ts" % WORK
    studio = Show("mute", [7], extra=[
        "--record-track", "Mix=master", "--record-track", "Aux A=aux:A", "--record-track", "Aux B=aux:B", "--record-track", "Marker=aux:C", "--record-track", "Dry=strip:3",
        "--allow-stream", "6", "--srt-output", "6=caller:127.0.0.1:%d" % Show.away, "--allow-record-strip", "3", "--record-track-codec", "pcm", "--patch-output", "pulse:fm_aux", "--patch-player", os.environ["PACAT"]])
    held.append(studio.stop)
    far = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-i", "srt://127.0.0.1:%d?mode=listener" % Show.away, "-map", "0:a", "-c", "copy", away], stderr=subprocess.DEVNULL)
    held.append(far.kill)
    with open(WORK + "/aux.f32", "wb") as f:
        ear = subprocess.Popen(["parec", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--channel-map=front-left,front-right", "--no-remix", "--device=fm_aux.monitor"], stdout=f, stderr=subprocess.DEVNULL)
    held.append(ear.kill)
    studio.cli("guest", "open", role="ADMIN")
    browser = Chromium("ana", studio.ca, eyes, mouth)
    held.append(browser.close)
    plain = browser.page

    def page(*words):
        made = plain(*words)
        made.call("Page.setBypassCSP", {"enabled": True})   # for the worker of WIRE
        made.call("Page.addScriptToEvaluateOnNewDocument", {"source": WIRE})
        return made
    browser.page = page
    guest = Guest(studio, browser, "Ana")
    guest.enter(7, share=("cam",))
    wait("the guest is over WebRTC", 15, lambda: guest.look()["state"] == "connected", 0.2)
    told = guest.page.run("document.body.innerText")
    judge("the guest page says that a recording may go on while the guest is not in the show", "record" in told and "muted" in told, next((l for l in told.splitlines() if "record" in l), "")[:200])
    guest.page.run(EARS)

    before = state(studio, 3)
    judge("a strip that sounds has no list of places", "mute=off" in before and "still-heard" not in before, before)
    grouped = state(studio, 6)
    judge("a strip in a muted group says so", "mute=off" in grouped and "group-mute=on" in grouped and "still-heard=-" in grouped, grouped)
    studio.cli("stream", "start", 6)
    studio.cli("record", "start", "--wait")
    wait("the stream arrives", 20, lambda: os.path.exists(away) and os.path.getsize(away) > 20000, 0.2)
    time.sleep(2)

    dice, desk = random.Random(SEED), Desk(studio)
    mark = False
    for turn in range(MUTES):
        for on in (True, False):
            desk.mute(3, on)
            mark = not mark
            desk.mute(4, mark)
            if turn == MUTES // 2 and on:
                during = state(studio, 3)
            time.sleep(dice.uniform(0.18, 0.7))
    judge("a muted strip says that its own recorded track goes on", "mute=on" in during and "still-heard=track" in during, during)
    took = sorted(desk.took)
    print("  info %d receipts, %.0f ms in the middle, %.0f ms at most" % (len(took), 1000 * took[len(took) // 2], 1000 * took[-1]), flush=True)
    time.sleep(2)
    heard, n = [], 0
    print("  info the guest's browser: " + guest.page.run("""(async()=>{for(const s of (await __peers.at(-1).getStats()).values())if(s.type==='inbound-rtp'&&s.kind==='audio')
return JSON.stringify({packets:s.packetsReceived,lost:s.packetsLost,late:s.packetsDiscarded,concealed:s.concealedSamples,silent:s.silentConcealedSamples,times:s.concealmentEvents,inserted:s.insertedSamplesForDeceleration,removed:s.removedSamplesForAcceleration})})()"""), flush=True)
    while True:
        piece = base64.b64decode(guest.page.run("__give(%d)" % n))
        heard.append(piece)
        n += len(piece) // 16384
        if len(piece) < 40 * 16384:
            break
    packets = []
    while True:
        some = json.loads(guest.page.run("__packets(%d)" % len(packets)))
        packets += some
        if len(some) < 1000:
            break
    if not packets:
        print("  info no packets: %s" % guest.page.run("globalThis.__steps?__steps.join(', '):'the tap is not in the page'"), flush=True)
    studio.cli("record", "stop", "--wait")
    desk.mute(3, True)
    after = state(studio, 3)
    judge("without the recording it is heard nowhere", "still-heard=-" in after, after)
    studio.cli("stream", "stop", 6)
    time.sleep(1)
    ear.terminate()
    held.remove(studio.stop)
    studio.stop()
    try:
        far.wait(10)
    except subprocess.TimeoutExpired:
        far.terminate()
        far.wait(10)

    print("  info the show is over, %.0f s of the guest's sound" % (len(b"".join(heard)) / 4 / RATE), flush=True)
    tracks = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a", "-show_entries", "stream=codec_name:stream_tags=title", "-of", "csv=p=0", whole_film(studio.record)], capture_output=True, text=True).stdout.split("\n")
    print("  info tracks: " + ", ".join(t for t in tracks if t), flush=True)
    mix = exact("recorded mix", samples(studio.record, 1), TONE)
    exact("recorded aux before the fader", samples(studio.record, 2), TONE)
    both, marker, dry = samples(studio.record, 3), samples(studio.record, 4), samples(studio.record, 5)
    # The neighbour's period is 64 samples, so what is left of it after one period is what else is there.
    rest = np.abs(both[64:] - both[:-64])
    worst = max((float(rest[a:b - 64].max()) for _, a, b, *_ in mix if b - a > 200), default=1.0)
    judge("beside a sounding neighbour nothing of the muted source is left either", worst <= FLOOR, "%.1f dBFS" % (20 * math.log10(max(worst, 1e-9))))
    level = lambda x: np.abs(x[:len(x) // 480 * 480]).reshape(-1, 480).max(1)[10:-10]
    judge("the dry track goes on through every mute, as the status says", level(dry).min() > 0.99 * LEVEL, "%.4f to %.4f" % (level(dry).min(), level(dry).max()))

    # The marker's changes in the order they were asked for: silent, sounding, silent ...
    turns = [n for a, b in ends(marker == 0, 1500) for n in (a, b)]
    turns = turns[:-1] if turns and turns[-1] == len(marker) else turns
    changes = [n for row in mix for n in (row[1], row[3])]
    if len(turns) != len(changes) or len(mix) != MUTES:
        judge("each change of the marker is found", False, "%d of %d" % (len(turns), len(changes)))
    else:
        # A marker that falls silent began 240 samples before its silence.
        began = [n - FADE if i % 2 == 0 else n for i, n in enumerate(turns)]
        late = [done - at for done, at in zip(changes, began)]
        judge("a change is complete within 5 ms of the first block that can know its receipt", max(late) <= FADE + 1, "%d samples at most, %d in the middle" % (max(late), sorted(late)[len(late) // 2]))

    coded("recorded program sound (%s)" % tracks[0].split(",")[0], samples(studio.record, 0), TONE)
    coded("SRT stream", samples(away, 0), TONE)
    raw = np.fromfile(WORK + "/aux.f32", np.float32)
    coded("aux output on the sound device", raw[:len(raw) // 2 * 2].reshape(-1, 2).astype(np.float64)[:, 0], TONE)
    # The page's own listening begins with short gaps of 10 to 20 ms in its first half second, long before the first mute.
    ears = np.frombuffer(b"".join(heard), np.float32).astype(np.float64)
    first = np.abs(ears[:RATE // 48 * 48]).reshape(-1, 48).max(1)
    print("  info the first second at the guest is not judged: %d ms of it below half the level" % int((first < LEVEL / 2).sum()), flush=True)
    steps = [(b[0] - a[0]) & 0xFFFFFFFF for a, b in zip(packets, packets[1:])]
    odd = [d for d in steps if d != 960]
    judge("every packet to the guest follows the one before by 20 ms", len(packets) > 100 and not odd, "%d packets, others %s" % (len(packets), odd[:8]))
    ogg(WORK + "/wire.opus", [base64.b64decode(d) for _, d in packets])
    # `talk bind` comes right after the call connects and changes who is left out of the return. The tone goes on over it.
    sent = samples(WORK + "/wire.opus", 0)
    peaks = np.abs(sent[:RATE]).reshape(-1, 48).max(1)
    quiet = ["%d ms at %.2f s" % (b - a, a / 1000) for a, b in ends(peaks < LEVEL / 2, 1) if b > 50]
    judge("guest's return as sent: no gap in the first second either, after its first 50 ms", not quiet, "; ".join(quiet))
    coded("guest's return as sent", sent[RATE:], TONE)
    coded("guest's return as played", ears[RATE:], TONE, gaps=False)


if __name__ == "__main__":
    held = []
    try:
        broken_silence()
        main(held)
    except Failed as why:
        judge("the story runs to its end", False, str(why)[-1500:])
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as why:
                print("  NOTE while ending: %s" % str(why)[:200], flush=True)
    sys.exit(1 if FAILED else 0)
