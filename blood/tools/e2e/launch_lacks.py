"""The case of launch_lacks.sh. The poor FFmpeg is the installed one behind a program that takes three lines out of its listings."""
import os, shutil, subprocess, sys

sys.path.insert(0, "tools/e2e")
import stream_lab as lab
from program_film import whole_film
from schedule_restart import FAILED, check
from stream_show import BIN, Show, target

WORK, KEY = os.environ["FM_WORK"], "0123456789abcdef"
clip = WORK + "/clip.mp4"
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30", "-f", "lavfi", "-i", "sine=500:r=48000", "-t", "4",
                "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-c:a", "aac", clip], check=True)
os.mkdir(WORK + "/poor")
with open(WORK + "/poor/ffmpeg", "w") as f:
    f.write("""#!/bin/sh
case " $* " in
*" -protocols "* | *" -encoders "*) '%s' "$@" | sed -e '/^ *srt$/d' -e '/^ *rtmps$/d' -e '/ libx265 /d' ;;
*) exec '%s' "$@" ;;
esac
""" % ((shutil.which("ffmpeg"),) * 2))
os.chmod(WORK + "/poor/ffmpeg", 0o755)
os.environ["PATH"] = WORK + "/poor:" + os.environ["PATH"]


def cli(*words):
    return subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % show.control, *words], capture_output=True, text=True, timeout=60,
                          env=dict(show.env, FREEMIX_CONTROL_TOKEN=show.token))


def recorder(n):
    return next(d for d in show.media()["destinations"] if d["kind"] == "recorder" and d["id"] == n)


try:
    os.mkdir(WORK + "/web")
    hls = target(3, "Hls", "hls://%s/web/main" % WORK, None)
    hls["reconnect_attempts"] = 0
    show = Show(WORK + "/show", [target(1, "Srt", "srt://127.0.0.1:%d" % lab.ports(1)[0], KEY), target(2, "Rtmps", "rtmps://media.example/app", KEY), hls], clip, [KEY],
                ("--record-program-2", WORK + "/second.mp4", "--record-codec-2", "hevc"), (320, 180))
    check("the show starts", show.p.poll() is None)
    for n, what in ((1, "SRT output"), (2, "RTMPS output")):
        row = show.state(n)
        check("stream %d is failed before anybody starts it" % n, row["state"] == "failed" and not row["desired"] and what in (row["fault"] or ""), row)
        said = [line for line in lab.text(show.log).splitlines() if "stream %d is left out" % n in line]
        check("the log says once what stream %d lacks and what helps" % n, len(said) == 1 and what in said[0] and "first in PATH" in said[0] and said[0].endswith("--allow-stream %d" % n), said)
    second = recorder(2)
    check("so is the HEVC recording", second["state"] == "failed" and "libx265" in (second["fault"] or ""), second)
    show.start(1, 2, 3)
    check("the playlist is published", show.live(3))
    check("a start changes nothing for the others", all(show.state(n)["state"] == "failed" and show.state(n)["desired"] for n in (1, 2)), [show.state(n) for n in (1, 2)])
    r = cli("record", "start", "2")
    check("who starts the HEVC recording is refused in words", r.returncode == 3 and "FFmpeg cannot make it" in r.stderr, "%d %s" % (r.returncode, r.stderr.strip()[-300:]))
    check("Program is recorded all the while", recorder(1)["state"] == "recording" and recorder(1)["accepted"] > 0, recorder(1))
    show.stop(3)
    code = show.end()
    check("the daemon ends with 1, because two outputs that were wanted never ran", code == 1, code)
    r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v:0", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0",
                        whole_film(show.dir + "/program.mp4")], capture_output=True, text=True)
    check("the recording of Program can be read", r.returncode == 0 and int(r.stdout.strip() or 0) > 30, r.stdout + r.stderr[-300:])
    check("no second file was made", not os.path.exists(WORK + "/second.mp4"))
    check("the stream key is nowhere", not show.leaks(), show.leaks())
finally:
    lab.end_all()
print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)) if FAILED else "PASS launch_lacks")
sys.exit(bool(FAILED))
