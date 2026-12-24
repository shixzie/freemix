"""The cases of replay_now.sh. Pictures carry the wall clock's frame number, so the judge knows what was on air when."""
import collections, datetime, glob, json, os, signal, struct, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

EVENTS, FRAMES = 100, 60
LIMIT_P95 = float(os.environ.get("FM_NOW_P95", "0.7"))
check = rx.check


class Daemon(rx.Daemon):
    """Four cameras, all with their own recording."""

    def launch(self):
        a = self.args
        if "--record-direct" in a:
            i = a.index("--record-direct")
            del a[i:i + 2]
            for cam in rx.CAMS:
                if f"{cam}={self.dir}/rec/cam{cam}.mp4" not in a:
                    a += ["--record-iso", f"{cam}={self.dir}/rec/cam{cam}.mp4"]
        super().launch()


def children(pid):
    """Resident MiB of the daemon, and of each encoder that writes a camera's file."""
    def of(p):
        try:
            return int(next(l for l in open(f"/proc/{p}/status") if l.startswith("VmRSS")).split()[1]) // 1024
        except (OSError, StopIteration):
            return 0
    out = []
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            mine = f"PPid:\t{pid}\n" in open(f"/proc/{p}/status").read()
            words = open(f"/proc/{p}/cmdline").read().split("\0")
        except OSError:
            continue
        if mine and "-frag_duration" in words:
            out.append(of(p))
    return of(pid), out


def fragments(path):
    """Pictures in every fragment of a movie, whether the first is a key picture, and holes in decode time."""
    data = open(path, "rb").read()
    def boxes(a, b):
        while a + 8 <= b:
            n, kind = struct.unpack(">I4s", data[a:a + 8])
            if n < 8 or a + n > b:
                raise SystemExit(f"{path}: a broken box {kind} at {a}")
            yield kind.decode("latin1"), a + 8, a + n
            a += n
    out = []
    for kind, a, b in boxes(0, len(data)):
        if kind != "moof":
            continue
        for k, a1, b1 in boxes(a, b):
            if k != "traf":
                continue
            inside = {x: (p, q) for x, p, q in boxes(a1, b1)}
            if struct.unpack(">I", data[inside["tfhd"][0] + 4:inside["tfhd"][0] + 8])[0] == 1:
                p = inside["trun"][0]
                flags, count = struct.unpack(">I", data[p:p + 4])[0] & 0xffffff, struct.unpack(">I", data[p + 4:p + 8])[0]
                out.append(count)
    return out


def main():
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    rx.CAMS[104] = 1100
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    d = None
    try:
        time.sleep(3)
        d = Daemon("now")
        end = time.time() + 40
        while time.time() < end:
            m = d.session()
            if len([f for f in m["files"] if f["start"] is not None]) == len(rx.CAMS):
                break
            time.sleep(0.3)
        else:
            raise SystemExit("not all cameras are recorded")
        time.sleep(8)
        zero, took, wanted = rx.number(m["start_timecode"]), [], []
        began = time.time()
        for i in range(EVENTS):
            now = datetime.datetime.now(datetime.timezone.utc)
            at = int(((now.hour * 60 + now.minute) * 60 + now.second + now.microsecond / 1e6) * rx.FPS) - zero
            t = time.monotonic()
            r = rx.capture(d, m, at - FRAMES, FRAMES, list(rx.CAMS), f"now{i}")
            if r.returncode != 0:
                check(f"event {i} is saved", False, r.stderr[-300:])
                return
            took.append(time.monotonic() - t)
            wanted.append(at - FRAMES)
            if i % 20 == 5:
                # Played at once, from the newest second: every camera's last pictures.
                e = max(x["id"] for x in d.status()["events"])
                d.do("reel", "create", f"now{i}", *[f"{e}:{c}" for c in rx.CAMS])
                reel = max(x["reel"] for x in d.status("reel")["reels"])
                r = d.do("reel", "export", reel, f"/exports/now{i}.mp4", "--wait", "--seconds", "120")
                check(f"event {i} is exported at once", r.returncode == 0)
            time.sleep(0.05 + i % 7 * 0.071)
        took.sort()
        pick = lambda p: took[min(EVENTS - 1, int(EVENTS * p))]
        daemon, encoders = children(d.p.pid)
        print(f"  {EVENTS} events in {time.time() - began:.0f} s; load {os.getloadavg()[0]:.1f} on {os.cpu_count()} cores; daemon {daemon} MiB, encoders {encoders} MiB")
        check(f"an event that ends now can be played within {LIMIT_P95} s, 95 of 100 times", pick(.95) <= LIMIT_P95, f"p50 {pick(.5):.2f} p95 {pick(.95):.2f} worst {took[-1]:.2f} s")
        left = glob.glob(f"{d.dir}/store/now/*")
        size = sum(os.path.getsize(p) for p in left)
        check("the newest second stays small", len(left) <= 3 * len(rx.CAMS), f"{len(left)} files, {size} bytes")
        check("the daemon ends in order", d.stop() == 0)
        check("nothing of the newest second is left", not os.listdir(f"{d.dir}/store/now"))
        m = d.session()
        for f in m["files"]:
            cam, path = f["role"]["Iso"]["input"], f"{d.dir}/rec/{f['file']}"
            runs = fragments(path)
            nums = rx.file_numbers(path)
            keys = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=flags,dts", "-of", "csv=p=0", path], capture_output=True, text=True)
            rows = [l.split(",") for l in keys.stdout.split()]
            at, starts = 0, []
            for n in runs:
                starts.append(at)
                at += n
            key = [i for i, r in enumerate(rows) if "K" in r[1]]
            steps = {int(b[0]) - int(a[0]) for a, b in zip(rows, rows[1:])}
            check(f"camera {cam}'s file has one fragment for each key frame, and every picture once", keys.stderr == "" and key == starts and at == len(nums) == f["frames"] and set(runs[:-1]) == {rx.FPS} and len(steps) == 1,
                  f"{len(runs)} fragments, {len(nums)} pictures, sizes {dict(collections.Counter(runs))}, steps {steps} {keys.stderr[:200]}")
            f["nums"] = nums
        for path in sorted(glob.glob(f"{d.dir}/out/now*.mp4")):
            i = int(os.path.basename(path)[3:-4])
            got, same, odd = rx.pictures(path), 0, []
            for k, cam in enumerate(rx.CAMS):
                f = next(x for x in m["files"] if x["role"]["Iso"]["input"] == cam)
                a = wanted[i] - f["start"]
                part = got[k * FRAMES:(k + 1) * FRAMES]
                same += sum(p == q and p is not None for p, q in zip(part, f["nums"][a:a + FRAMES]))
                odd += [(cam, n, p, f["nums"][a + n], "file has", f["nums"][a + n - 1:a + n + 2]) for n, p in enumerate(part) if p is None or p != f["nums"][a + n]]
            x, worst = rx.sound(path), 0
            for k, cam in enumerate(rx.CAMS):
                f = next(x for x in m["files"] if x["role"]["Iso"]["input"] == cam)
                if "heard" not in f:
                    f["heard"] = rx.sound(f"{d.dir}/rec/{f['file']}")
                a = wanted[i] - f["start"]
                worst = max(worst, rx.apart(x[(k * FRAMES + 1) * 1600:((k + 1) * FRAMES - 1) * 1600], f["heard"][(a + 1) * 1600:(a + FRAMES - 1) * 1600], rx.CAMS[cam]))
            check(f"event {i} sounds like the files, without a hole", worst < 0.02, f"differs by {worst:.4f} at most in any 20 ms")
            check(f"event {i} played what the files have, to its last picture", len(got) == same == FRAMES * len(rx.CAMS), f"{same} of {len(got)} {odd}")
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    if rx.FAILED:
        print("failed: " + ", ".join(rx.FAILED))
        raise SystemExit(1)


main()
