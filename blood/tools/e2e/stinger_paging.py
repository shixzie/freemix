"""The cases of stinger_paging.sh."""
import glob, json, os, secrets, signal, socket, subprocess, sys, time, urllib.request
from program_film import whole_film

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
DAEMON = f"{BIN}/freemixd"
W, H, FPS, SLOTS, FRAMES, CUT = 1920, 1080, 30, 8, 60, 31
PICTURE = W * H * 4
MIB = 1 << 20
TOKEN, OPERATOR = secrets.token_hex(32), secrets.token_hex(32)
FAILED = []
DAEMONS = []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (f" | {detail}" if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


# ------------------------------------------------------------------ the clips: 16 x 6 cells of 120 x 180 pixels

def code(slot, n):
    bits = [(n >> (5 - i)) & 1 for i in range(6)] + [(slot >> (2 - i)) & 1 for i in range(3)]
    check4 = (n ^ n >> 4 ^ slot * 5) & 15
    return bits + [(check4 >> (3 - i)) & 1 for i in range(4)] + [1, 0, 1]


def cells(slot, n):
    """Number and slot, the same inverted, a cover that is only shut around the cut, half red, and two clear rows."""
    row = code(slot, n)
    out = b"".join(bytes([255 * b] * 3 + [255]) for b in row) + b"".join(bytes([255 - 255 * b] * 3 + [255]) for b in row)
    out += bytes([200, 200, 0, 255 if abs(n - CUT) < 12 else 128]) * 16
    return out + bytes([255, 0, 0, 128]) * 16 + bytes(4) * 32


def make_clips(folder):
    for slot in range(SLOTS):
        # Half of them in the two formats that Stingers are usually made in. HD that names no matrix is read as BT.709,
        # and FFmpeg writes BT.601 without a name when it is not told.
        how = ["-c:v", "qtrle", "-pix_fmt", "argb"] if slot % 2 == 0 else ["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"]
        matrix = "" if slot % 2 == 0 else ":out_color_matrix=bt709,format=yuva444p10le,setparams=colorspace=bt709"
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgba", "-s", "16x6", "-r", str(FPS), "-i", "pipe:0",
                        "-f", "lavfi", "-i", f"sine=frequency={400 + 100 * slot}:sample_rate=48000:duration={FRAMES / FPS}",
                        "-vf", f"scale={W}:{H}:flags=neighbor{matrix}", *how, "-c:a", "pcm_s16le", f"{folder}/s{slot}.mov"],
                       input=b"".join(cells(slot, n) for n in range(FRAMES)), check=True)


def read_recording(path):
    """(slot, number) or None, the cell colours of the half red row and of a clear row, for every picture."""
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "scale=16:6:flags=area", "-fps_mode", "passthrough",
                          "-pix_fmt", "rgb24", "-f", "rawvideo", "-"], capture_output=True, check=True).stdout
    size, out = 16 * 6 * 3, []
    for at in range(0, len(raw), size):
        p = raw[at:at + size]
        a = [sum(p[i * 3:i * 3 + 3]) / 3 for i in range(16)]
        b = [sum(p[48 + i * 3:48 + i * 3 + 3]) / 3 for i in range(16)]
        got = None
        if all(abs(x - y) > 150 for x, y in zip(a, b)):
            bits = [1 if x > y else 0 for x, y in zip(a, b)]
            n, slot = int("".join(map(str, bits[:6])), 2), int("".join(map(str, bits[6:9])), 2)
            if bits == code(slot, n):
                got = (slot, n)
        cover, half, clear = (tuple(p[r * 48 + 24:r * 48 + 27]) for r in (2, 3, 5))
        out.append((got, cover, half, clear))
    return out


def side(clear):
    """Which source is below: 1 is blue, 2 is green."""
    r, g, b = clear
    return 1 if b > 150 and g < 60 and r < 60 else 2 if g > 150 and b < 60 and r < 60 else None


# ------------------------------------------------------------------ the daemon

def ports(n):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


class Daemon:
    def __init__(self, name, clips, preload=True):
        self.dir, self.bundle = f"{WORK}/{name}", f"{WORK}/{name}.freemix"
        for d in ("rec", "home"):
            os.makedirs(f"{self.dir}/{d}")
        subprocess.run([f"{BIN}/freemix-cli", "new", self.bundle], check=True, stdout=subprocess.DEVNULL)
        whole = json.load(open(self.bundle + "/project.json"))
        p = whole["project"]
        rate = {"num": FPS, "den": 1}
        p["settings"]["frame_rate"] = rate
        p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
        for row in p["inputs"]:
            if "Simulated" in row["kind"]:
                shade = (0, 0, 200) if row["id"]["value"] == 1 else (0, 200, 0)
                row["kind"] = {"Simulated": {"video": {"Solid": dict(zip(("red", "green", "blue", "alpha"), (*shade, 255)))}, "audio": "Silence", "video_format": {}}}
        strip0 = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
        row0 = p["inputs"][0]
        os.makedirs(self.bundle + "/assets", exist_ok=True)
        p["stingers"] = []
        for slot in range(SLOTS):
            row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
            row.update(id={"value": 101 + slot}, name=f"Sting {slot + 1}", kind={"Media": {"asset_uri": f"asset://s{slot}.mov", "playback": {}}})
            strip["input"] = {"value": 101 + slot}
            p["inputs"].append(row)
            p["input_audio_strips"].append(strip)
            os.link(f"{clips}/s{slot}.mov", f"{self.bundle}/assets/s{slot}.mov")
            p["stingers"].append({"slot": slot + 1, "media_input": {"value": 101 + slot}, "preload": preload, "cut_point_frames": CUT,
                                  "audio_policy": "StingerOnly", "missing_media_fallback": "KeepProgram"})
        json.dump(whole, open(self.bundle + "/project.json", "w"))
        self.http, self.control = ports(2)
        self.log = f"{self.dir}/daemon.log"
        env = dict(os.environ, HOME=f"{self.dir}/home", FREEMIX_ADMIN_TOKEN=TOKEN, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=secrets.token_hex(32))
        self.p = subprocess.Popen([DAEMON, "serve", self.bundle, "--native-media", "--port", str(self.http), "--control-listen", f"127.0.0.1:{self.control}",
                                   "--record-program", f"{self.dir}/rec/a.mp4", "--record-bitrate-kbps", "20000"],
                                  stdin=subprocess.DEVNULL, stdout=open(self.log, "w"), stderr=subprocess.STDOUT, env=env)
        DAEMONS.append(self)
        self.until("the daemon to answer", lambda: self.get("/api/status"), 60)

    def get(self, path):
        try:
            ask = urllib.request.Request(f"http://127.0.0.1:{self.http}{path}", headers={"Authorization": f"Bearer {OPERATOR}"})
            return json.loads(urllib.request.urlopen(ask, timeout=10).read())
        except OSError:
            return None

    def until(self, what, test, seconds=90):
        end = time.time() + seconds
        while time.time() < end:
            if self.p.poll() is not None:
                break
            got = test()
            if got:
                return got
            time.sleep(0.02)
        print(open(self.log).read()[-2500:])
        print("  inputs", [(i["input"], i["state"], i["buffered"], i["fault"]) for i in (self.get("/api/media/status") or {}).get("inputs", [])])
        print("  status", json.dumps((self.get("/api/media/status") or {}).get("stinger_buffers"))[:1500])
        raise SystemExit(f"FAIL waited in vain for {what}")

    def cli(self, *words):
        r = subprocess.run([f"{BIN}/freemix-cli", "remote", f"127.0.0.1:{self.control}", *map(str, words)], capture_output=True, text=True,
                           env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN), timeout=60)
        if r.returncode:
            print("  " + " ".join(map(str, words)) + " -> " + (r.stderr + r.stdout)[-400:])
        return r.returncode == 0

    def listing(self):
        r = subprocess.run([f"{BIN}/freemix-cli", "remote", f"127.0.0.1:{self.control}", "mix", "list"], capture_output=True, text=True,
                           env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN), timeout=60)
        return r.stdout.splitlines()

    def slots(self):
        """Reports of the clips by slot, each with the bytes the daemon says it holds."""
        rows = {b["input"] - 101: b for b in self.get("/api/media/status")["stinger_buffers"]}
        return [rows.get(s) for s in range(SLOTS)]

    def loaded(self):
        rows = self.slots()
        return rows if all(r and r["state"] in ("ready", "failed") for r in rows) else None

    def idle(self):
        s = self.get("/api/status")
        return s if s and s["transition_duration_frames"] == 0 else None

    def children(self, *with_words):
        out = []
        for path in glob.glob("/proc/[0-9]*/stat"):
            try:
                pid = int(path.split("/")[2])
                if int(open(path).read().rsplit(")", 1)[1].split()[1]) != self.p.pid:
                    continue
                words = open(f"/proc/{pid}/cmdline").read()
                if all(w in words for w in with_words):
                    out.append(pid)
            except OSError:
                pass
        return out

    def memory(self):
        """Anonymous memory of the daemon, and what the FFmpeg decoders of its movies have for themselves, in MiB."""
        def pss(pid):
            try:
                rows = dict(line.split(":", 1) for line in open(f"/proc/{pid}/smaps_rollup").read().splitlines()[1:])
                return int(rows["Pss"].split()[0]) / 1024, int(rows["Anonymous"].split()[0]) / 1024
            except OSError:
                return 0, 0
        kids = [pss(pid)[0] for pid in self.children(".mov", "rawvideo")]
        return round(pss(self.p.pid)[1]), round(sum(kids)), len(kids)

    def take(self, slot, frames=FRAMES):
        self.until("the transition before to end", self.idle)
        if not self.cli("stinger", "fire", slot + 1, frames):
            raise SystemExit("FAIL a take was refused")

    def stop(self):
        self.p.send_signal(signal.SIGTERM)
        try:
            return self.p.wait(60)
        except subprocess.TimeoutExpired:
            self.p.kill()
            self.p.wait()
            return "killed"

    def end(self):
        """For a run that failed: a decoder that this script has stopped goes on, or the daemon would wait for it."""
        if self.p.poll() is None:
            for pid in self.children():
                try:
                    os.kill(pid, signal.SIGCONT)
                except ProcessLookupError:
                    pass
            print("  the daemon still ran, exit", self.stop(), flush=True)


def watch_listing(d):
    """What an operator reads while eight clips of 2 s load one after the other: loading and how far, and never missing."""
    seen = [[] for _ in range(SLOTS)]
    end = time.time() + 90
    while time.time() < end and not all(s and s[-1][0] == "ready" for s in seen):
        for line in d.listing():
            words = line.split()
            if len(words) < 4 or words[0] != "stinger":
                continue
            now = (words[3], next((w[7:] for w in words if w.startswith("loaded=")), ""))
            if now not in seen[int(words[1]) - 1][-1:]:
                seen[int(words[1]) - 1].append(now)
    states = [[state for state, _ in s] for s in seen]
    far = sorted({int(n.rstrip("%")) for s in seen for _, n in s if n})
    check("the listing says ready for every slot once it is", all(s and s[-1] == "ready" for s in states), [s[-1:] for s in states])
    # The first clip can be there before the first question. The last cannot.
    check("the listing says loading, and never missing, while a clip is read", "loading" in states[-1] and not any("missing" in s for s in states), states)
    check("the listing says how far a clip is", len(far) > 1 and far[-1] > 0, far)


def settled(d):
    """The ordinary readers of the eight inputs have played out, so that no measurement has their decoders."""
    d.until("the ordinary readers", lambda: all(i["state"] == "ended" for i in d.get("/api/media/status")["inputs"] if i["input"] > 100))
    low = d.memory()
    for _ in range(20):
        time.sleep(0.1)
        low = min(low, d.memory())
    return low


def judge(d, takes):
    m = json.load(open(glob.glob(f"{d.dir}/rec/freemix-session-*.json")[0]))
    rec = next(f for f in m["files"] if f["file"].endswith("a.mp4"))
    seen = read_recording(whole_film(f"{d.dir}/rec/a.mp4"))
    # The manifest logs a Stinger on the frame where it switches the source.
    began = [s["at"] - rec["start"] - CUT for s in m["switches"] if s.get("effect")]
    check("the manifest has every take", len(began) == len(takes), f"{len(began)} of {len(takes)}, {len(seen)} pictures recorded")
    for (slot, note), at in zip(takes, began):
        clip = [seen[at + i][0] for i in range(FRAMES)]
        numbers = [c[1] if c and c[0] == slot else None for c in clip]
        sides = [side(s[3]) for s in seen[at - 1:at + FRAMES + 1]]
        alone = seen[at - 1][0] is None and seen[at + FRAMES][0] is None
        cut = [i - 1 for i in range(1, len(sides)) if sides[i] != sides[i - 1]]
        shut = all(max(abs(a - b) for a, b in zip(seen[at + i][1], (200, 200, 0))) < 30 for i in range(CUT - 11, CUT + 12))
        # Half red over blue or green: the clip's alpha is alive on both sides of the cut.
        want = {1: (128, 0, 100), 2: (128, 100, 0)}
        keyed = all(max(abs(a - b) for a, b in zip(seen[at + i][2], want.get(side(seen[at + i][3]), (999,) * 3))) < 30 for i in range(FRAMES))
        good = alone and cut == [CUT] and keyed and None not in sides
        if "stopped" in note:
            # The held picture is from before the cover shuts, so the cut is seen through it.
            holds = sum(a == b for a, b in zip(numbers, numbers[1:]))
            ahead = [i for i, n in enumerate(numbers) if n is None or n > i]
            check(f"slot {slot + 1} {note}: last picture held, cut on its frame, end on its frame", good and holds > 5 and not ahead and numbers[-1] == FRAMES - 1,
                  f"cut {cut} shown {numbers}")
        else:
            check(f"slot {slot + 1} {note}: pictures 0..{FRAMES - 1} on Program frames {at}..{at + FRAMES - 1}, cut at {CUT} under the cover, alpha kept",
                  good and shut and numbers == list(range(FRAMES)), "" if good and shut and numbers == list(range(FRAMES)) else f"alone {alone} cut {cut} shut {shut} keyed {keyed} e.g. {seen[at + 5]} {seen[at + 50]} shown {numbers}")


def main():
    clips = f"{WORK}/clips"
    os.makedirs(clips)
    make_clips(clips)
    plain = Daemon("plain", clips, preload=False)
    before = settled(plain)
    print("  without Stingers: daemon %d MiB, %d MiB in %d movie decoders" % before, "exit", plain.stop())
    d = Daemon("show", clips)
    watch_listing(d)
    rows = d.until("every slot to load or fail", d.loaded)
    after = settled(d)
    check("eight 1080p Stingers of two seconds are ready together", all(r["state"] == "ready" and r["frames"] == FRAMES for r in rows), [r["fault"] for r in rows if r["fault"]])
    own, kids = after[0] - before[0], after[1] - before[1]
    held, rolling = sum(r["bytes"] for r in rows), sum(r["rolling"] for r in rows)
    print("  with Stingers: daemon %d MiB, %d MiB in %d movie decoders" % after)
    print(f"  the daemon says: {held / MIB:.1f} MiB resident and {rolling / MIB:.1f} MiB for passes; {(held + rolling) / MIB / SLOTS:.1f} MiB a slot; whole clips would be {SLOTS * FRAMES * PICTURE / MIB:.0f} MiB")
    check("the slots cost what the daemon says", own <= (held + rolling) / MIB * 1.1 + 32, f"daemon +{own} MiB = {own / SLOTS:.1f} a slot; decoders +{kids} MiB = {kids / SLOTS:.1f} a slot; in all {(own + kids) / SLOTS:.1f} a slot")
    d.cli("record", "start", "--wait")
    d.until("a second of recording", lambda: d.get("/api/media/status")["destinations"][0]["accepted"] > FPS)
    takes, peak, late = [], after, 2
    for slot in range(SLOTS):
        d.take(slot)
        takes.append((slot, "take"))
        d.until("the take to begin", lambda: d.get("/api/status")["transition_elapsed_frames"] > 0)
        while not d.idle():
            now = d.memory()
            peak = tuple(map(max, peak, now))
    d.take(7)
    takes.append((7, "again at once"))
    quiet = [r["late"] for r in d.slots()]
    print("  most during the takes: daemon %d MiB, %d MiB in %d movie decoders" % peak)
    # The decoder of one clip is stopped as soon as the take has started it.
    d.until("the transition before to end", d.idle)
    fire = subprocess.Popen([f"{BIN}/freemix-cli", "remote", f"127.0.0.1:{d.control}", "stinger", "fire", str(late + 1), str(FRAMES)],
                            env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN), stdout=subprocess.DEVNULL)
    stopped = d.until("the decoder of the take", lambda: d.children(f"s{late}.mov", "rawvideo"))
    for pid in stopped:
        os.kill(pid, signal.SIGSTOP)
    takes.append((late, "with its decoder stopped"))
    d.until("the middle of the take", lambda: d.get("/api/status")["transition_elapsed_frames"] >= CUT + 7)
    for pid in stopped:
        os.kill(pid, signal.SIGCONT)
    check("the take was accepted", fire.wait(60) == 0)
    d.until("the late take to end", d.idle)
    lates = [r["late"] for r in d.slots()]
    check("only the stopped decoder was late", not any(quiet) and lates[late] > 5 and sum(lates) == lates[late], f"late {quiet} then {lates}")
    # Another file under the same name in the middle of a take: that take has the old one open and plays it to its
    # end; then the slot says that it cannot play again.
    d.take(1)
    takes.append((1, "while its file is replaced"))
    d.until("the take to be under way", lambda: d.get("/api/status")["transition_elapsed_frames"] >= 15)
    os.replace(f"{clips}/s0.mov", f"{d.bundle}/assets/s1.mov")
    row = d.until("the replaced file to be noticed", lambda: d.slots()[1]["state"] == "failed" and d.slots()[1])
    check("a replaced file disarms its slot and gives its memory back", row["fault"] == "SourceError.Replaced" and row["bytes"] == 0 and row["rolling"] == 0, row)
    was = d.get("/api/status")["desired_program"]
    d.cli("stinger", "fire", 2, FRAMES)
    now = d.get("/api/status")
    check("the next take of it follows the fallback", now["transition_duration_frames"] == 0 and now["desired_program"] == was)
    dest = d.get("/api/media/status")["destinations"][0]
    check("the recorder missed nothing", dest["repeated"] == 0 and dest["dropped"] == 0, {k: dest[k] for k in ("accepted", "repeated", "silent", "dropped")})
    at = dest["accepted"]
    d.until("the last pictures", lambda: d.get("/api/media/status")["destinations"][0]["accepted"] > at + 15)
    d.cli("record", "stop", "--wait")
    pids = d.children()
    check("the daemon ends cleanly and takes its decoders along", d.stop() == 0 and not [p for p in pids if os.path.exists(f"/proc/{p}")])
    judge(d, takes)
    if FAILED:
        raise SystemExit(f"FAIL {len(FAILED)}: {FAILED}")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, lambda *_: sys.exit("FAIL stopped from outside"))
    try:
        main()
    finally:
        for daemon in DAEMONS:
            daemon.end()
