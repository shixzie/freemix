"""The cases of replay_size.sh. usage: replay_size.py CASE...   CASE = WIDTHxHEIGHTpFPSxCAMERAS, such as 1920x1080p60x1"""
import glob, json, os, re, shutil, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_speed as rs
from url_lib import server

EVENT, SAMPLES = 10, 8


class Daemon(rs.Daemon):
    """Records only Program and the camera that is judged."""

    def launch(self):
        for flag, value in (("--record-direct", "103="), ("--record-iso", "102=")):
            for i in range(len(self.args) - 1):
                if self.args[i] == flag and self.args[i + 1].startswith(value):
                    del self.args[i:i + 2]
                    break
        super().launch()


def rows(d):
    out = {}
    for r in json.loads(d.cli("stats", "--json").stdout)["rows"]:
        out[(r["metric"], r.get("subject", ""))] = r.get("value")
    return out


def memory(d):
    """MiB: the daemon's own and shared file memory, then each encoder's own."""
    def of(pid):
        with open(f"/proc/{pid}/smaps_rollup") as f:
            found = dict(re.findall(r"^(\w+): +(\d+) kB", f.read(), re.M))
        return round((int(found["Private_Dirty"]) + int(found["Private_Clean"])) / 1024)
    kids = []
    for stat in glob.glob("/proc/[0-9]*/stat"):
        try:
            text = open(stat).read()
            if text.rsplit(")", 1)[1].split()[1] == str(d.p.pid) and "ffmpeg" in text:
                kids.append(of(text.split()[0]))
        except (OSError, KeyError):
            pass
    return of(d.p.pid), sorted(kids, reverse=True)


def form(case):
    return tuple(map(int, re.fullmatch(r"(\d+)x(\d+)p(\d+)x(\d+)", case).groups()))


def one(case):
    w, h, fps, count = form(case)
    rx.RATE, rx.FPS, rs.SIZE = (fps, 1), fps, (w, h)
    rs.STORED = [101, 102][:count]
    rx.SENT = ["-vf", f"scale={w}:{h}:flags=neighbor"]
    cams = [rx.Camera(c) for c in rs.STORED]
    d = None
    try:
        time.sleep(3)
        d = Daemon("size" + case)
        time.sleep(EVENT + 8)
        r = d.do("replay", "capture-last", EVENT)
        if not rx.check(f"{case}: the last {EVENT} s are whole", r.returncode == 0, rows(d).get(("show.skipped", ""))):
            print("  ", d.status().get("storage"))
        else:
            event = max(e["id"] for e in d.status()["events"])
            d.do("replay", "cue", rs.DECK, event, "--angle", rs.CAM)
            d.switch("preview", input=rs.DECK)
            d.switch("cut")
            time.sleep(1)
            before = rows(d)
            d.do("replay", "play", rs.DECK, "--speed", 100)
            seen = []
            for _ in range(SAMPLES):
                time.sleep(1)
                seen.append(rows(d))
            own, encoders = memory(d)
            time.sleep(EVENT - SAMPLES + 2)
            after = rows(d)
            # Statistics cover the last seconds; the newest of them is all play.
            s = seen[-1]
            ms = lambda n: round((s.get((n, "")) or 0) / 1000, 1)
            threads = sorted(((v or 0, k[1]) for k, v in s.items() if k[0] == "cpu.thread"), reverse=True)[:6]
            disk = max((x.get(k) or 0 for x in seen for k in x if k[0] == "disk.written"), default=0)
            print(f"  {case}: frame work p50 {ms('show.work_p50')} p95 {ms('show.work_p95')} p99 {ms('show.work_p99')} max {ms('show.work_max')} of {ms('show.budget')} ms; media p99 {ms('show.media_p99')} ms; "
                  f"late {after[('show.late', '')] - before[('show.late', '')]}, skipped {after[('show.skipped', '')] - before[('show.skipped', '')]} in the play")
            print(f"  {case}: threads in thousandths of a core {threads}; FFmpeg {s.get(('cpu.ffmpeg', ''))}; load {os.getloadavg()[0]:.1f} on {os.cpu_count()}")
            print(f"  {case}: daemon {own} MiB of its own, encoders {encoders} MiB; the store writes {w * h * 4 * fps * count / 1e6:.0f} MB/s, the disk {disk / 1e6:.0f} MB/s at most; {d.status()['storage']}")
            rx.check(f"{case}: the daemon ends in order", d.stop() == 0)
            m = d.session()
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        if d:
            shutil.rmtree(f"{d.dir}/store", ignore_errors=True)
    if r.returncode != 0:
        return
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): whole_film(f"{d.dir}/rec/{f['file']}") for f in m["files"]}
    live = [n[1] for n in rx.file_numbers(files[rs.CAM]) if n]
    program = [n[1] for n in rx.file_numbers(files["Program"]) if n and n[0] == rs.CAM]
    start = max((i for i in range(1, len(program)) if program[i] < program[i - 1] - fps), default=0)
    shown = program[start:]
    n, odd, same = rs.judge(shown, live, 1, 1)
    steps = {}
    got = rs.trim(shown, 1, 1)
    for a, b in zip(got, got[1:]):
        steps[b - a] = steps.get(b - a, 0) + 1
    given = {}
    for a, b in zip(live, live[1:]):
        given[b - a] = given.get(b - a, 0) + 1
    rx.check(f"{case}: Program shows every stored picture of the play as often as it should", same and n > (EVENT - 1) * fps, f"{n} compared, steps {steps}, {len(odd)} odd; steps of the camera in the show {given}")


def main():
    if shutil.disk_usage(rx.WORK).free < 14 << 30:
        raise SystemExit("replay_size needs 14 GiB of free disk")
    rows = [(case, "every picture of a play at this size and rate", form(case)) for case in sys.argv[1:]]
    rs.note(rows)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    try:
        for case in sys.argv[1:]:
            one(case)
    finally:
        mtx.kill()
    rs.note(rows)
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


main()
