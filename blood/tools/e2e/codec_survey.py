"""Exercise the host's hardware encoders and decoders with synthetic video.

One trial per advertised backend, codec and depth. A driver name in -encoders
or -hwaccels alone is insufficient. Require a hardware frame on decode and
software-decode every encoded sample. Never infer speed from these tiny jobs.
"""
import argparse
from pathlib import Path
import os
import subprocess
import tempfile


BACKENDS = {
    # encoder suffix, decoder, decoded device pixel format
    "nvidia": ("nvenc", "cuda", "cuda"),
    "intel": ("qsv", "qsv", "qsv"),
    "vaapi": ("vaapi", "vaapi", "vaapi"),
    "apple": ("videotoolbox", "videotoolbox", "videotoolbox_vld"),
    "amd": ("amf", "d3d11va", "d3d11"),
}
SOFTWARE = {
    "h264": ("libx264", "-preset", "ultrafast"),
    "hevc": ("libx265", "-preset", "ultrafast", "-x265-params", "pools=1:frame-threads=1"),
    "av1": ("libaom-av1", "-cpu-used", "8", "-row-mt", "1"),
    "prores": ("prores_ks", "-profile:v", "standard"),
}
FRAMES = 4
SIZE = "640x360"


def run(*args):
    try:
        p = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-loglevel", "error", *args],
                           capture_output=True, text=True, timeout=12)
    except subprocess.TimeoutExpired:
        return False, "timeout"
    if p.returncode:
        return False, next(iter(p.stderr.strip().splitlines()), f"exit {p.returncode}")[:200]
    return True, p.stdout


def encode(path, codec, depth, backend=None, *, encoders=()):
    pixel = "nv12" if depth == 8 else "p010le"
    init = []
    if backend is None:
        encoder = SOFTWARE[codec]
        pixel = "yuv420p" if depth == 8 else "yuv420p10le"
        if codec == "av1" and encoder[0] not in encoders and "libsvtav1" in encoders:
            encoder = ("libsvtav1", "-preset", "12", "-svtav1-params", "lp=2")
        if codec == "prores":
            pixel = "yuv422p10le"
    else:
        encoder = [codec + "_" + BACKENDS[backend][0]]
        if backend == "vaapi":
            init = ["-init_hw_device", "vaapi=va", "-filter_hw_device", "va"]
            pixel += ",hwupload"
        elif backend == "apple":
            encoder.extend(["-allow_sw", "0"])
            if codec == "prores":
                encoder.extend(["-profile:v", "standard"])
                pixel = "p210le"
    ok, text = run(*init, "-f", "lavfi", "-i", f"testsrc2=size={SIZE}:rate=30",
                   "-frames:v", str(FRAMES), "-vf", "format=" + pixel, "-c:v", *encoder,
                   "-threads", "2", "-y", str(path))
    if not ok:
        return ok, text
    p = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0",
                        "-show_entries", "stream=codec_name,pix_fmt,width,height", "-of", "default=nw=1",
                        str(path)], capture_output=True, text=True, timeout=10)
    meta = dict(line.split("=", 1) for line in p.stdout.splitlines() if "=" in line)
    expected = {"yuv420p", "yuvj420p"} if depth == 8 else {"yuv420p10le"}
    if codec == "prores":
        expected = {"yuv422p10le"}
    if (p.returncode or meta.get("codec_name") != codec or
            f"{meta.get('width')}x{meta.get('height')}" != SIZE or
            meta.get("pix_fmt") not in expected):
        return False, f"unexpected encoded stream: {meta}"
    return decode(path, depth)


def decode(path, depth, backend=None, *, codec=None):
    options, filters = [], []
    if backend:
        _, method, surface = BACKENDS[backend]
        options = ["-hwaccel", method, "-hwaccel_output_format", surface]
        # A software decoder cannot satisfy hwdownload. Do not count a silent fallback.
        target = "nv12" if depth == 8 else "p010le"
        filters = ["-vf", "hwdownload,format=" + ("p210le" if codec == "prores" else target)]
    ok, text = run("-xerror", *options, "-i", str(path), *filters, "-threads", "1", "-f", "framemd5", "-")
    if not ok:
        return ok, text
    frames = [line for line in text.splitlines() if line and not line.startswith("#")]
    if len(frames) != FRAMES or len({line.split(",")[-1] for line in frames}) < 2:
        return False, "wrong frame count or frozen picture"
    return True, f"{FRAMES} moving frames"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--require", choices=BACKENDS, help="require H.264 8-bit encode and decode for this backend")
    args = parser.parse_args()
    ok, listing = run("-encoders")
    if not ok:
        raise SystemExit(listing)
    encoders = {parts[1] for row in listing.splitlines() if len(parts := row.split()) >= 2 and parts[0].startswith("V")}
    ok, methods = run("-hwaccels")
    if not ok:
        raise SystemExit(methods)
    passed = set()
    with tempfile.TemporaryDirectory(dir=os.environ.get("FM_WORK")) as tmp:
        for codec, depth in (("h264", 8), ("hevc", 8), ("hevc", 10), ("av1", 8), ("av1", 10), ("prores", 10)):
            ext = ".mov" if codec == "prores" else ".mkv"
            source = Path(tmp) / ("source" + ext)
            ok, text = encode(source, codec, depth, encoders=encoders)
            print("software", codec, depth, "ok" if ok else "unavailable", text, flush=True)
            if codec == "h264" and not ok:
                raise SystemExit("FAIL: need working H.264 software reference")
            for backend, (suffix, method, _) in BACKENDS.items():
                for direction in ("encode", "decode"):
                    if direction == "encode":
                        if f"{codec}_{suffix}" not in encoders:
                            continue
                        good, reason = encode(Path(tmp) / ("hardware" + ext), codec, depth, backend)
                    else:
                        if not ok or method not in methods.split():
                            continue
                        good, reason = decode(source, depth, backend, codec=codec)
                    if good:
                        passed.add((backend, codec, depth, direction))
                    print(backend, codec, depth, direction, "ok" if good else "unavailable", reason, flush=True)
    print(f"Hardware trials completed successfully: {len(passed)}")
    if args.require and not all((args.require, "h264", 8, kind) in passed for kind in ("encode", "decode")):
        raise SystemExit("FAIL: required H.264 hardware path unavailable")


if __name__ == "__main__":
    main()
