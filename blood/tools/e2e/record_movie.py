"""The cases of record_movie.sh. Program is a movie whose every picture says its number. Slot 1 records it as H.264, which is the
judge: it has a picture for every tick. Slot 2 records the codec that is tested and meets the faults."""
import glob, json, os, re, shutil, signal, struct, subprocess, sys, time, urllib.request
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from delay_kit import coded, movie_bundle
from schedule_media import read_pictures
from own_mount import runs_as
from schedule_restart import OPERATOR, WORK, check, note

MOVIE, FRAMES = 50, 2400
# FFmpeg's name in the file, its encoder, its profile as ffprobe prints it.
CODECS = {"prores": ("prores", "prores_ks", "Standard"), "dnxhr-hqx": ("dnxhd", "dnxhd", "DNXHR HQX")}
# The daemon leaves a disk with less room than this alone (SPACE_FLOOR).
FLOOR = 512 << 20
# A disk of 900 MB. Empty if the script was given none: then nothing runs out of room and the spare disk stays unused.
SMALL = os.environ.get("SMALL_DISK", "")


class Daemon(show.Daemon):
    def slot(self, n):
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + OPERATOR})
        with urllib.request.urlopen(q, timeout=10) as r:
            return next(d for d in json.load(r)["destinations"] if d["kind"] == "recorder" and d["id"] == n)

    def encoders(self, word):
        out = []
        for pid in subprocess.run(["pgrep", "-P", str(self.p.pid)], capture_output=True, text=True).stdout.split():
            try:
                with open("/proc/%s/cmdline" % pid, "rb") as f:
                    if word.encode() in f.read().split(b"\0"):
                        out.append(int(pid))
            except OSError:
                pass
        return out

    def said(self):
        with open(self.log) as f:
            return f.read()

    def until(self, what, good, limit):
        end = time.time() + limit
        while time.time() < end:
            if good():
                return True
            time.sleep(0.1)
        return check(what, False, self.slot(2))


def fragments(path):
    """(where its mdat's samples begin, where it ends, pictures) of each whole fragment. The first track is the picture's."""
    out, at, count = [], 0, 0
    with open(path, "rb") as f:
        data = f.read()
    while at + 8 <= len(data):
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        if size < 8 or at + size > len(data):
            break
        if kind == b"moof":
            count, i = 0, at + 8
            while i < at + size:
                n, name = struct.unpack(">I4s", data[i:i + 8])
                if name == b"traf":
                    j, track = i + 8, 0
                    while j < i + n:
                        m, inner = struct.unpack(">I4s", data[j:j + 8])
                        if inner == b"tfhd":
                            track = struct.unpack(">I", data[j + 12:j + 16])[0]
                        if inner == b"trun" and track == 1:
                            count += struct.unpack(">I", data[j + 12:j + 16])[0]
                        j += m
                i += n
        if kind == b"mdat":
            out.append((at + 8, at + size, count))
        at += size
    return out


def plays(path, codec):
    """Whether ffprobe and FFmpeg read the whole file without a complaint, and it is what was asked for."""
    r = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,codec_name,profile,pix_fmt,width,height", "-of", "json", path], capture_output=True, text=True)
    s = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", path, "-map", "0:v", "-map", "0:a", "-f", "null", "-"], capture_output=True, text=True)
    tracks = json.loads(r.stdout or "{}").get("streams", [])
    v = next((x for x in tracks if x["codec_type"] == "video"), {})
    a = [x["codec_name"] for x in tracks if x["codec_type"] == "audio"]
    name, _, profile = CODECS[codec]
    good = not r.stderr and not s.stderr and s.returncode == 0
    good = good and (v.get("codec_name"), v.get("profile"), v.get("pix_fmt"), v.get("width"), v.get("height")) == (name, profile, "yuv422p10le", 640, 360) and a == ["pcm_s24le"]
    return check("%s plays, 10-bit 4:2:2 with 24-bit PCM" % os.path.basename(path), good, "" if good else (v, a, (r.stderr + s.stderr)[:400]))


def between(whole, before, after):
    """Ticks between two files, from the recording of slot 1. None if it does not hold both edges."""
    end, begin = next((p for p in reversed(before) if p), None), next((p for p in after if p), None)
    if end not in whole or begin not in whole:
        return None
    # A picture that was repeated at an edge is partly in the file beside it.
    inside = sum(1 for p in whole if p and end[1] < p[1] < begin[1])
    return inside + whole.count(end) - before.count(end) + whole.count(begin) - after.count(begin)


def unnumbered(pictures):
    """Where the pictures without a number lie: (first, last) of each run of them."""
    out = []
    for i, p in enumerate(pictures):
        if not p:
            if out and out[-1][1] == i - 1:
                out[-1][1] = i
            else:
                out.append([i, i])
    return out


def begun(pictures):
    """Without what Program showed before the playlist began. Both slots record from the launch on."""
    return pictures[next((i for i, p in enumerate(pictures) if p), len(pictures)):]


def in_order(pictures, behind=0):
    """Whether they are numbered pictures of the movie, each after the one before or held once more. A picture that a slot held for some
    ticks because its encoder was behind is followed by one that is as much further on."""
    got = [p[1] for p in pictures if p]
    return len(got) == len(pictures) > 0 and all(0 <= b - a <= 2 + behind for a, b in zip(got, got[1:])) and len(set(got)) > len(got) * 0.8


def left_out(judge, got):
    """Numbers between the first and the last one of `got` that it has less or more often than the judge. A picture that is held at
    an edge is partly in the file beside it, so the edges are `between`'s."""
    first, last = min(p[1] for p in got), max(p[1] for p in got)
    want, have = ([p[1] for p in some if p and first < p[1] < last] for some in (judge, got))
    return [(n, want.count(n), have.count(n)) for n in sorted(set(want + have)) if want.count(n) != have.count(n)]


def alone(judge, got, rows):
    """Of the numbers that `left_out` found, those that no repeat explains. A slot that is behind holds one picture for as many ticks as
    it then leaves pictures out: in that stretch, whichever slot it was, as many are there too often as are missing. A picture that is
    really missing spoils the sum. A stretch at an edge of the file may have its other half outside."""
    odd, first, last = {n: have - want for n, want, have in rows}, min(p[1] for p in got), max(p[1] for p in got)
    out, run, inside = [], [], False
    # The first and the last number are never odd, so each stretch ends within the loop.
    for n in sorted({p[1] for p in judge + got if p and first <= p[1] <= last}):
        if n in odd:
            run.append(n)
            continue
        if run and inside and n != last and sum(odd[m] for m in run):
            out += run
        run, inside = [], n != first
    return out


def held_back(rows):
    """Pictures that the slots repeated because an encoder was behind, by the daemon's own count. Each slot has its own encoder, so one
    can repeat where the other does not. The silent ones are ticks that the show skipped, which both repeat alike."""
    return sum(r.get("repeated", 0) - r.get("silent", 0) for r in rows)


def like_the_judge(judge, parts, files, room, behind):
    """The pictures of each file of slot 2 against those of slot 1. What lies between two files is `between`'s. A picture that a slot
    repeated is there once too often, and the one in whose place it stands once too seldom: `behind` of each are excused, side by side."""
    names = [os.path.relpath(path, room + "/..") for path in files]
    check("the judge's own pictures are the show's, in order", in_order(begun(judge), behind), (len(begun(judge)), "without a number: %s" % unnumbered(begun(judge))[:6]))
    early = len(parts[0]) - len(begun(parts[0]))
    check("before the playlist b.mov has no more pictures than the judge", early <= len(judge) - len(begun(judge)), (early, len(judge) - len(begun(judge))))
    firsts = [begun(p)[:1] for p in (judge, parts[0])]
    check("b.mov begins with the picture that the judge begins with", all(firsts) and abs(firsts[0][0][1] - firsts[1][0][1]) <= behind, (firsts, "repeated: %d" % behind))
    wrong, single = [], []
    for name, got in zip(names, [begun(parts[0])] + parts[1:]):
        if check("%s: its pictures are the show's, in order" % name, in_order(got, behind), (len(got), "without a number: %s" % unnumbered(got)[:6])):
            rows = left_out(judge, got)
            wrong += [(name,) + row for row in rows]
            single += [(name, n) for n in alone(judge, got, rows)]
    less, more = (sum(max(0, sign * (want - have)) for _, _, want, have in wrong) for sign in (1, -1))
    check("inside the files no picture of the judge is missing or there too often, but for those that the daemon tells as repeated",
          less <= behind and more <= behind and not single, "missing %d, too often %d, repeated %d%s" % (less, more, behind, ", (file, number, judge, file's): %s" % wrong[:6] if wrong else "") + ("; no repeat explains %s" % single[:6] if single else ""))


def session_rows(folders):
    out = {}
    for folder in folders:
        for path in glob.glob(folder + "/freemix-session*.json"):
            with open(path) as f:
                for row in json.load(f)["files"]:
                    # Relative to the manifest. Two disks can each have a file of the same name.
                    out[os.path.normpath(folder + "/" + row["file"])] = row
    return out


def case(codec):
    print("== " + codec, flush=True)
    name, encoder, _ = CODECS[codec]
    room, spare = "%s/room-%s" % (SMALL or WORK, codec), "%s/spare-%s" % (WORK, codec)
    os.mkdir(room)
    os.mkdir(spare)
    try:
        faults(codec, name, encoder, room, spare)
    finally:
        for d in show.DAEMONS:
            if d.p.poll() is None:
                left = d.encoders("pipe:0")
                d.p.kill()
                d.p.wait()
                for pid in left:
                    try:
                        os.kill(pid, signal.SIGKILL)
                    except OSError:
                        pass
        # The next codec needs the room.
        shutil.rmtree(room)


def faults(codec, name, encoder, room, spare):
    movie = WORK + "/movie.mp4"
    if not os.path.exists(movie):
        coded(MOVIE, FRAMES, movie)
    show.BUNDLE = movie_bundle("show-" + codec, {"Media": {"asset_uri": "asset://movie.mp4"}}, movie, MOVIE, (640, 360))
    asked = ("--record-program-2", room + "/b.mov", "--record-codec-2", codec, "--record-fallback-dir", spare)
    d = Daemon(*asked)
    note(runs_as(d.p.pid))
    for words in (["playlist", "set", "off", "1:%d:9000:cut" % MOVIE], ["playlist", "start"]):
        r = d.cli(*words)
        check(" ".join(words), r.returncode == 0, r.stderr.strip()[:200])
    if not d.until("the MOV is recorded", lambda: d.slot(2)["state"] == "recording" and len(d.encoders(encoder)) == 1, 20):
        return
    told = d.slot(2)["format"]
    check("the status says what is recorded", (told["codec"], told["encoder"], told["container"], told.get("depth"), told.get("mix_depth")) == (codec, encoder, "mov", 10, 8), told)
    time.sleep(5)

    # 1. The encoder dies. The take goes on in b-002.mov.
    os.kill(d.encoders(encoder)[0], signal.SIGKILL)
    d.until("the cut is told", lambda: "FREEMIXD_RECORDER_CUT\tv=1\tslot=2" in d.said(), 10)
    d.until("the take goes on", lambda: d.slot(2)["state"] == "recording" and len(d.encoders(encoder)) == 1, 15)
    time.sleep(4)

    # 2. The disk has less room than the floor. The take goes on on the spare one.
    files = [room + "/b.mov", room + "/b-002.mov"]
    if SMALL:
        free = os.statvfs(room).f_bavail * os.statvfs(room).f_frsize
        with open(room + "/fill", "wb") as f:
            os.posix_fallocate(f.fileno(), 0, free - FLOOR + (20 << 20))
        d.until("the spare disk takes over", lambda: d.slot(2).get("storage_switches", 0) == 1, 15)
        time.sleep(4)
        # The first file of the take on that disk, so it has the take's plain name.
        files.append(spare + "/b-002.mov")
    row = d.slot(2)
    behind = held_back([d.slot(1), row])
    missing, disk_lost = row.get("missing", 0), row["recording"]["lost_frames"]
    cuts = re.findall(r"FREEMIXD_RECORDER_CUT\tv=1\tslot=2\t.*?reason=([a-z_]+)", d.said())
    check("one cut, with its reason, and the disk left nothing out", cuts == ["ffmpeg_exited"] and disk_lost == 0, (cuts, disk_lost))

    # 3. The daemon dies, and the end of the last file never reached the disk.
    d.p.kill()
    d.p.wait()
    time.sleep(2)
    there = sorted(glob.glob(room + "/b*.mov") + glob.glob(spare + "/b*.mov"))
    if not check("three files, the last one on the spare disk" if SMALL else "two files", there == sorted(files), there):
        return
    whole = fragments(files[-1])
    if not check("the last file has fragments to lose one of", len(whole) > 4 and all(n for _, _, n in whole), whole[-3:]):
        return
    begin, end, gone = whole[-1]
    had = sum(n for _, _, n in whole)
    held = read_pictures(files[-1])
    check("before the tear it holds every picture of its fragments", len(held) == had, (len(held), had))
    os.truncate(files[-1], (begin + end) // 2)
    if SMALL:
        os.remove(room + "/fill")

    # 4. The same command again.
    after = Daemon(*asked)
    lines = re.findall(r"FREEMIXD_RECORDING_RECOVERY\tv=1\tstatus=(\w+)\tcount=(\d+)(.*)", after.said())
    note("recovery: %s" % lines)
    note("manifests: %s" % sorted(os.path.relpath(p, WORK) for d in (WORK, room, spare) for p in glob.glob(d + "/.freemix-record-*.fmr")))
    # The judge's file and the last one of slot 2. Slot 1's pass meets the manifest of slot 2 on the spare disk, which both have: it
    # mends a part that lies there, and leaves one in slot 2's own folder to slot 2's pass.
    check("the launch mends the recordings and none fails", {s for s, _, _ in lines} <= {"recovered", "elsewhere"} and
          sum(int(n) for s, n, _ in lines if s == "recovered") == 2 and
          any(int(n) > 0 for n in re.findall(r"\ttruncated_bytes=(\d+)", " ".join(x for _, _, x in lines))), lines)
    after.until("the new launch records into a file of its own", lambda: after.slot(2)["state"] == "recording", 20)
    time.sleep(3)
    after.p.terminate()
    check("the second daemon ends in order", after.p.wait(60) == 0)
    check("it wrote b-003.mov", os.path.exists(room + "/b-003.mov") and plays(room + "/b-003.mov", codec), sorted(os.listdir(room)))

    # What there is, what is gone.
    if not all([plays(p, codec) for p in files]):
        return
    parts = [read_pictures(p) for p in files]
    judge = read_pictures(whole_film(d.record))
    like_the_judge(judge, parts, files, room, behind)
    lost = between(judge, parts[0], parts[1])
    note("%s: %s pictures found; lost: %s with the killed encoder (told %d), %s at the change of disks, %d with the torn tail" % (
        codec, [len(p) for p in parts], lost, missing, between(judge, parts[1], parts[2]) if SMALL else "none", had - len(parts[-1])))
    # Exact: slot 1 has a picture for every tick, and `between` counts ticks, so a picture that either file repeats changes nothing.
    check("the killed encoder cost the pictures that the daemon tells", lost is not None and lost > 0 and lost == missing, (lost, missing))
    if SMALL:
        check("the change of disks cost none", between(judge, parts[1], parts[2]) == 0)
    check("the torn tail cost the pictures of one fragment and no other", len(parts[-1]) == had - gone and 0 < gone <= 9 and parts[-1] == held[:had - gone], (had, gone, len(parts[-1])))
    rows = session_rows([room, spare])
    mine = [rows.get(os.path.normpath(p), {}) for p in files]
    check("the session has the files with their pictures and their codec",
          [(r.get("frames"), (r.get("video") or {}).get("codec")) for r in mine] == [(len(p), name) for p in parts] and all(r["state"] != "Recording" for r in mine),
          [(r.get("file"), r.get("frames"), r.get("state"), r.get("video")) for r in mine])


try:
    asked = list(CODECS) if sys.argv[1:] == ["both"] else sys.argv[1:]
    for one in asked:
        case(one)
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS record_movie" + ("" if SMALL else ", all but the change of disks"))
sys.exit(1 if show.FAILED else 0)
