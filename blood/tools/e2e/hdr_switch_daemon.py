"""The run behind hdr_switch_daemon.sh. Every picture of the movie says its number in the band of schedule_media.py. Below the
band it is one grey, PQ of 203 cd/m2: 211 of 255 where it is converted (MEDIA.md), 148 where it is shown as it is."""
import copy, json, os, struct, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import CELL, H, W, header_cells, read_header
from schedule_restart import check, note

WORK, BIN, FPS = os.environ["FM_WORK"], os.environ["FM_BIN"], 30
MOVIE, MARK, FRAMES = 50, 9, 2700
# Codes of 10 bits in limited range. The white of the band is far above 1000 cd/m2, so that it is white either way.
BLACK, WHITE, GREY = 64, 800, 572
CONVERTED, FLAT, NEAR = 211, 148, 14
# A stand is measured, not judged, but one of this length is a fault: a table that is not ready in 20 s is given up.
SECONDS_LIMIT, FIRST_LIMIT = 10, 30


def movie(path):
    """The movie in 10 bits, marked as PQ."""
    code = lambda v: struct.pack("<H", v)
    body, chroma = code(GREY) * (W * (H - 20)), code(512) * (W * H // 2)
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-",
                          "-c:v", "libx264", "-preset", "veryfast", "-crf", "8", "-g", "12", "-pix_fmt", "yuv420p10le", "-color_range", "tv",
                          "-color_primaries", "bt2020", "-color_trc", "smpte2084", "-colorspace", "bt2020nc", path], stdin=subprocess.PIPE)
    for n in range(FRAMES):
        band = b"".join(code(WHITE if bit else BLACK) * CELL for bit in header_cells(MARK, n))
        p.stdin.write(band * 20 + body + chroma)
    p.stdin.close()
    if p.wait():
        raise SystemExit("FAIL the movie could not be made")
    said = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=color_transfer,pix_fmt", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.strip()
    check("control: the movie is marked as PQ in 10 bits", "smpte2084" in said and "yuv420p10le" in said, said)


def build():
    bundle = WORK + "/hdr.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    movie(bundle + "/assets/film.mp4")
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row, strip = copy.deepcopy(p["inputs"][0]), copy.deepcopy(p["input_audio_strips"][0])
    play = {"trim_in": 0, "trim_out": None, "end_action": "Loop", "end_trigger_lead_frames": 0, "speed_basis_points": 10000, "audio_speed_policy": "Mute",
            "audio_stream": None, "start_frame": 0, "live_edge_offset_frames": None, "idle_completion_refreshes": 0}
    row.update(id={"value": MOVIE}, name="Film", kind={"Media": {"asset_uri": "asset://film.mp4", "playback": play}})
    strip["input"] = {"value": MOVIE}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["main_mix"] = {"desired_program": {"value": MOVIE}, "desired_preview": p["inputs"][0]["id"]}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    show.BUNDLE = bundle


def row_of(d):
    lines = [l for l in d.cli("input", "list").stdout.splitlines() if l.startswith("input id=%d " % MOVIE)]
    return lines[0] if lines else ""


def says(d, name, *words, limit=40):
    """Waits until the row of the movie has all these words. The answer is how long that took."""
    began, line = time.time(), ""
    while time.time() - began < limit:
        line = row_of(d)
        if all(" " + w in line for w in words):
            check(name, True, "after %.2f s" % (time.time() - began))
            return
        time.sleep(0.05)
    check(name, False, line)


def order(d, *words):
    r = d.cli(*words)
    check(" ".join(words), r.returncode == 0, (r.stderr or r.stdout).strip()[:300] if r.returncode else "")


def stop(d):
    d.p.terminate()
    check("daemon %d ends" % d.number, d.p.wait(60) == 0, d.p.returncode)


def pictures(path):
    """(number, level of the grey) of each recorded picture; the number is None where the band cannot be read."""
    size = W * H
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "scale=%d:%d:in_range=auto:out_range=full" % (W, H),
                          "-pix_fmt", "gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    out = []
    while len(raw := p.stdout.read(size)) == size:
        row = raw[10 * W:11 * W]
        head = read_header([sum(row[i * CELL + 3:i * CELL + 7]) / 4 for i in range(32)])
        part = raw[100 * W + 100:100 * W + 140]
        out.append((head[1] if head and head[0] == MARK else None, sum(part) / len(part)))
    p.wait()
    return out


def look(level):
    return "converted" if abs(level - CONVERTED) <= NEAR else "flat" if abs(level - FLAT) <= NEAR else "neither"


def judge(d, first, wanted, limits):
    """The looks that Program had, in order, and each change: the picture before it stands, and the movie goes on from there."""
    got = pictures(whole_film(d.record))
    start = next((i for i, (n, _) in enumerate(got) if n is not None), len(got))
    got = got[start:]
    check("run %d: from its first picture on, Program always shows a whole picture of the movie" % d.number, len(got) > 5 * FPS and all(n is not None for n, _ in got),
          "%d pictures, %d not whole" % (len(got), sum(n is None for n, _ in got)))
    looks = [look(level) for _, level in got]
    turns = [i for i in range(1, len(got)) if looks[i] != looks[i - 1]]
    seen = looks[:1] + [looks[i] for i in turns]
    if not check("run %d: Program is %s" % (d.number, ", ".join([first, *wanted])), seen == [first, *wanted], " ".join(seen[:20])):
        return []
    stands = []
    for i, limit in zip(turns, limits):
        # The last picture before the change stands from where its number was first seen.
        at = i - 1
        while at > 0 and got[at - 1][0] == got[i - 1][0]:
            at -= 1
        stood, jump = (i - at) / FPS, (got[i][0] - got[i - 1][0]) % FRAMES
        stands.append(stood)
        note("run %d, to %s: the last picture stood for %.2f s, then the movie went on %d pictures further" % (d.number, looks[i], stood, jump))
        check("run %d: the movie goes on from its place" % d.number, jump <= FPS // 2 or jump >= FRAMES - FPS // 2, "%d, then %d" % (got[i - 1][0], got[i][0]))
        check("run %d: and does not stand for good" % d.number, stood < limit, "%.2f s" % stood)
    return stands


def main():
    build()
    d = show.Daemon()
    says(d, "the list says that the movie is converted", "hdr=hdr_mapped")
    check("and nothing of a choice", " hdr_unconverted=true" not in row_of(d))
    time.sleep(3)
    for turn in range(3):
        order(d, "input", "hdr", str(MOVIE), "unconverted")
        says(d, "the list says that it was switched off", "hdr_unconverted=true", "hdr=hdr_unmapped", "hdr_reason=switched_off")
        time.sleep(3)
        # The last time by undo, which takes the choice back like any edit.
        order(d, *(["undo"] if turn == 2 else ["input", "hdr", str(MOVIE), "convert"]))
        says(d, "the list says that it is converted again", "hdr=hdr_mapped")
        time.sleep(3)
    order(d, "input", "hdr", str(MOVIE), "unconverted")
    says(d, "the list says that it was switched off", "hdr_reason=switched_off")
    time.sleep(3)
    stop(d)
    # A new daemon has no table yet, so its first conversion makes one while the picture stands.
    e = show.Daemon()
    says(e, "the choice is there after a restart", "hdr_unconverted=true", "hdr_reason=switched_off")
    time.sleep(4)
    order(e, "input", "hdr", str(MOVIE), "convert")
    says(e, "and the first conversion of a daemon comes too", "hdr=hdr_mapped", limit=FIRST_LIMIT)
    time.sleep(4)
    stop(e)
    turns = ["flat", "converted"] * 3 + ["flat"]
    stands = judge(d, "converted", turns, [SECONDS_LIMIT] * 7)
    first = judge(e, "flat", ["converted"], [FIRST_LIMIT])
    if stands and first:
        print("STANDS on %s, load %.1f: to flat %s s; to converted, table there, %s s; first conversion of a daemon %.2f s" % (
            os.uname().machine, os.getloadavg()[0], " ".join("%.2f" % x for x in stands[::2]), " ".join("%.2f" % x for x in stands[1::2]), first[0]))


try:
    main()
finally:
    for one in show.DAEMONS:
        if one.p.poll() is None:
            one.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS hdr_switch_daemon")
sys.exit(bool(show.FAILED))
