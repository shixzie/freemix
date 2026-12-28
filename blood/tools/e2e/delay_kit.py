"""A movie that says on every picture which one it is, with a beep at 0.25 s of each second, and a show that holds it."""
import json, os, struct, subprocess

from schedule_media import H, W, picture

WORK, BIN, FPS = os.environ["FM_WORK"], os.environ["FM_BIN"], 30
OTHER = 51


def coded(clip, frames, *out, sound=None):
    """Pictures 0..frames with their usual beeps or the caller's 48 kHz stereo s16le track."""
    pcm = WORK + "/sound%d.pcm" % clip
    if sound is None:
        second = b"".join(struct.pack("<hh", *[(16000 if int(i / 48000 * 2000) % 2 else -16000) if 12000 <= i < 13920 else 0] * 2) for i in range(48000))
        sound = second * (frames // FPS)
    with open(pcm, "wb") as f:
        f.write(sound)
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-", "-f", "s16le", "-ar", "48000", "-ac", "2", "-i", pcm,
                          "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-g", "15", "-bf", "0", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k", *out], stdin=subprocess.PIPE)
    for n in range(frames):
        p.stdin.write(picture(clip, n))
    p.stdin.close()
    if p.wait():
        raise RuntimeError("ffmpeg could not make clip %d" % clip)


def movie_bundle(name, kind, asset=None, movie=50, size=(W, H)):
    bundle = WORK + "/" + name + ".freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    if asset:
        os.link(asset, bundle + "/assets/movie.mp4")
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": size[0], "height": size[1]}, rate={"num": FPS, "den": 1})
    for number, title, what in ((movie, "Delayed", kind), (OTHER, "Not granted", "Color")):
        row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
        row.update(id={"value": number}, name=title, kind=what)
        strip["input"] = {"value": number}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    p["automix"].update(enabled=True, master_afv=True)
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle
