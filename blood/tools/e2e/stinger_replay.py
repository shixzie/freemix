"""The cases of stinger_replay.sh."""
import json, os, shutil, sys, threading, time, urllib.request
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_speed as rs
import stinger_paging as sp
from url_lib import server

SECONDS, EVENT = 10, 20
CORES = 32  # With fewer, a show that is behind before the first Stinger is no verdict on Stingers.
WAVES = [int(n) for n in os.environ.get("STINGERS_AT_ONCE", "4").split()]
sp.FRAMES, sp.CUT = SECONDS * sp.FPS, SECONDS * sp.FPS // 2
short = sp.code
sp.code = lambda slot, n: short(slot, n % 64)  # The clips have room for six bits.
rs.SIZE = (sp.W, sp.H)


class Daemon(rs.Daemon):
    """Two stored cameras and a deck, eight Stingers, and as many mixes as take one at once, of which mix 2 is recorded."""

    def launch(self):
        path = self.bundle + "/project.json"
        whole = json.load(open(path))
        p = whole["project"]
        row0 = json.loads(json.dumps(next(i for i in p["inputs"] if i["id"]["value"] == 1)))
        strip0 = json.loads(json.dumps(next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)))
        p["stingers"], p["secondary_mixes"] = [], []
        os.makedirs(self.bundle + "/assets", exist_ok=True)
        for slot in range(8):
            row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
            row.update(id={"value": 201 + slot}, name=f"Sting {slot + 1}", kind={"Media": {"asset_uri": f"asset://s{slot}.mov", "playback": {}}})
            strip["input"] = {"value": 201 + slot}
            p["inputs"].append(row)
            p["input_audio_strips"].append(strip)
            os.link(f"{rx.WORK}/clips/s{slot}.mov", f"{self.bundle}/assets/s{slot}.mov")
            p["stingers"].append({"slot": slot + 1, "media_input": {"value": 201 + slot}, "preload": True, "cut_point_frames": sp.CUT,
                                  "audio_policy": "Muted", "missing_media_fallback": "KeepProgram"})
            if slot >= max(WAVES):
                continue
            p["secondary_mixes"].append({"number": slot + 2, "name": f"Mix {slot + 2}", "mode": "PreviewProgram", "program": {"Input": {"input": {"value": 1}}},
                                         "preview": {"Input": {"input": {"value": 2}}}})
        for n in (2,):
            p["logical_outputs"].append({"slot": n, "output": {"value": n}, "source": {"Mix": {"number": n}}, "overlays": "All", "audio": "Master"})
            self.args += [f"--record-program-{n}", f"{self.dir}/rec/mix{n}.mp4", f"--record-output-{n}", str(n)]
        json.dump(whole, open(path, "w"))
        super().launch()

    def media(self):
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/media/status", headers={"Authorization": f"Bearer {rx.OPERATOR}"})
        return json.loads(urllib.request.urlopen(ask, timeout=10).read())

    def stingers(self):
        rows = {b["input"] - 201: b for b in self.media()["stinger_buffers"]}
        return [rows.get(s) for s in range(8)]

    def skipped(self):
        return next(r["value"] for r in json.loads(self.cli("stats", "--json").stdout)["rows"] if r["metric"] == "show.skipped")

    def own(self):
        with open(f"/proc/{self.p.pid}/smaps_rollup") as f:
            return next(int(line.split()[1]) // 1024 for line in f if line.startswith("Anonymous:"))


def wait(what, test, seconds=90, why=lambda: ""):
    end = time.time() + seconds
    while time.time() < end:
        got = test()
        if got:
            return got
        time.sleep(0.05)
    raise SystemExit(f"FAIL waited in vain for {what} | {why()}")


def ready(d):
    rows = d.stingers()
    return rows if all(r and r["state"] in ("ready", "failed") for r in rows) else None


def ended(d):
    """Asks the daemon to stop. One that does not end in order says why in its log, or was killed after a minute."""
    began = time.time()
    code = d.stop()
    if not rx.check("the daemon ends in order", code == 0, f"{code} after {time.time() - began:.1f} s"):
        print("--- end of the daemon log\n" + "".join(open(d.log, errors="replace").readlines()[-30:]), flush=True)
    return code == 0


def too_small(d, why):
    """Ends a run that says nothing about Stingers: no verdict on a small machine, a failure on one that should do. The daemon must
    end in order in both."""
    ended(d)
    if os.cpu_count() >= CORES:
        rx.check("the machine carries the show before the first Stinger", False, why)
    if rx.FAILED:
        raise SystemExit(1)
    print(f"NO VERDICT: {why} on {os.cpu_count()} cores, so nothing was learnt about Stingers beside a replay; this needs {CORES} cores with nothing beside it")
    raise SystemExit(75)


def loaded(d):
    """The clips once all are ready or failed. Loading that is only slow is the machine's; loading that stands still is a fault."""
    end, moved, most = time.time() + 240, time.time(), -1
    while time.time() < end:
        if ready(d):
            return ready(d)
        rows = [r for r in d.stingers() if r]
        if sum(r["frames"] for r in rows) > most:
            most, moved = sum(r["frames"] for r in rows), time.time()
        if time.time() - moved > 60:
            raise SystemExit(f"FAIL no picture of a Stinger was loaded for 60 s | {rows}")
        time.sleep(0.2)
    too_small(d, f"after 240 s only {sum(r['state'] == 'ready' for r in rows)} of 8 Stingers were loaded and the show had skipped {d.skipped()} ticks")


def wave(d, count):
    """Slot n on mix n + 2, `count` of them as near to each other as one operator can start them."""
    before, skipped = wait("all slots to be ready", lambda: ready(d)), d.skipped()
    d.do("replay", "cue", rs.DECK, d.event, "--angle", rs.CAM)
    d.do("replay", "play", rs.DECK, "--speed", 100)
    time.sleep(1)
    results = []
    # One after the other, as each command names the revision it was made for.
    fire = threading.Thread(target=lambda: [results.append(d.do("mix", "stinger", str(s + 2), s + 1, sp.FRAMES).returncode) for s in range(count)])
    fire.start()
    bytes_most = rolling_most = own = together = 0
    end = time.time() + SECONDS + 2
    while time.time() < end:
        rows = d.stingers()
        rolling = [r["rolling"] for r in rows]
        bytes_most, rolling_most = max(bytes_most, sum(r["bytes"] for r in rows)), max(rolling_most, sum(rolling))
        together, own = max(together, sum(r > 0 for r in rolling)), max(own, d.own())
        time.sleep(0.1)
    fire.join()
    after = d.stingers()
    lates = [a["late"] - b["late"] for a, b in zip(after, before)]
    print(f"  {count} at once: {bytes_most / sp.MIB:.0f} MiB resident and {rolling_most / sp.MIB:.0f} MiB for passes at most; daemon {own} MiB of its own; load {os.getloadavg()[0]:.1f} on {os.cpu_count()}")
    rx.check(f"{count} Stingers of {SECONDS} s were on air together", results == [0] * count and together == count, f"{results}, {together} with a running pass")
    rx.check(f"{count} at once: the pictures stay within their bound", bytes_most <= 800 * sp.MIB and rolling_most <= 8 * 9 * sp.PICTURE)
    rx.check(f"{count} at once: no Stinger held a picture and the show skipped none", not any(lates) and d.skipped() == skipped, f"held {lates}, skipped {d.skipped() - skipped}")


def main():
    if shutil.disk_usage(rx.WORK).free < 14 << 30:
        raise SystemExit("stinger_replay needs 14 GiB of free disk")
    os.makedirs(f"{rx.WORK}/clips")
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    sp.make_clips(f"{rx.WORK}/clips")
    rx.SENT = ["-vf", f"scale={sp.W}:{sp.H}:flags=neighbor"]
    mtx, cams, d = server(rx.WORK, rx.CONFIG), [], None
    try:
        cams = [rx.Camera(c) for c in rs.STORED]
        time.sleep(3)
        d = Daemon("many")
        rows = loaded(d)
        rx.check(f"eight 1080p Stingers of {SECONDS} s are ready together", all(r["state"] == "ready" and r["frames"] == sp.FRAMES for r in rows), [r["fault"] for r in rows if r["fault"]])
        rx.check("mix 2 is recorded", d.do("record", "start", 2, "--wait").returncode == 0)
        time.sleep(EVENT)
        rx.check("an event is captured", d.do("replay", "capture-last", EVENT).returncode == 0)
        event = max(d.status()["events"], key=lambda e: e["id"])
        d.event, behind = event["id"], d.skipped()
        rows = [(r["metric"], r["value"]) for r in json.loads(d.cli("stats", "--json").stdout)["rows"] if r["metric"].startswith("show.work") or r["metric"] in ("cpu.system", "cpu.pressure", "cpu.show_thread")]
        print(f"  before any Stinger: the show skipped {behind}; {rows}; load {os.getloadavg()[0]:.1f}")
        if behind:
            too_small(d, f"the show had skipped {behind} ticks before the first Stinger")
        rx.check("the event can be played", d.do("replay", "cue", rs.DECK, d.event, "--angle", rs.CAM).returncode == 0, event)
        if rx.FAILED:
            raise SystemExit(1)
        d.switch("preview", input=rs.DECK)
        d.switch("cut")
        for count in WAVES:
            wave(d, count)
        if not ended(d):
            raise SystemExit(1)  # Its files are cut short, so nothing can be read from them.
        m = d.session()
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        if d:
            shutil.rmtree(f"{d.dir}/store", ignore_errors=True)
        mtx.kill()
    for n in (2,):
        shown = [s[0][1] if s[0] and s[0][0] == n - 2 else None for s in sp.read_recording(whole_film(f"{d.dir}/rec/mix{n}.mp4"))]
        runs, run = [], []
        for x in shown + [None]:
            if x is not None:
                run.append(x)
            elif run:
                runs.append(run)
                run = []
        want = [i % 64 for i in range(sp.FRAMES)]
        rx.check(f"mix {n} shows every picture of its Stinger once and in order in every take", runs == [want] * len(WAVES),
                 [(len(r), sum(a == b for a, b in zip(r, r[1:]))) for r in runs])
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]) if not isinstance(f["role"], str) else f["role"]: whole_film(f"{d.dir}/rec/{f['file']}")
             for f in m["files"] if f["file"].endswith("program.mp4") or f["file"].endswith(f"cam{rs.CAM}.mp4")}
    live = [n[1] for n in rx.file_numbers(files[rs.CAM]) if n]
    program = [n[1] for n in rx.file_numbers(files["Program"]) if n and n[0] == rs.CAM]
    starts = [0] + [i for i in range(1, len(program)) if program[i] < program[i - 1] - rx.FPS] + [len(program)]
    for count, a, b in zip(WAVES, starts[-len(WAVES) - 1:], starts[-len(WAVES):]):
        n, odd, same = rs.judge(program[a:b], live, 1, 1)
        rx.check(f"{count} at once: the deck on Program plays every stored picture as often as it should", same and n > SECONDS * sp.FPS, f"{n} compared, {len(odd)} odd {odd[:5]}")
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


main()
