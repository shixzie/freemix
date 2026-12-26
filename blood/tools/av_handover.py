"""Offline RTP handover using a verified local av_managed.py capture."""
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys

from av_managed import verify


def prepare(source, out):
    verify(source)
    device = (source / "managed.h264").read_bytes()
    rows = (source / "managed.packets").read_text().splitlines()
    assert len(rows) == 4
    offset = 0
    for i, line in enumerate(rows):
        size = int(line.split()[4])
        assert 0 < size <= 524288
        (out / f"h{i}").write_bytes(device[offset:offset + size])
        offset += size
    assert offset == len(device)
    raw = subprocess.check_output([
        "ffmpeg", "-v", "error", "-nostdin", "-f", "rawvideo", "-pix_fmt", "yuv420p",
        "-s", "1280x720", "-r", "30", "-i", source / "managed.i420",
        "-c:v", "libx264", "-profile:v", "baseline", "-level", "3.1", "-threads", "2",
        "-x264-params", "aud=1:repeat-headers=1:keyint=2:scenecut=0", "-f", "h264", "pipe:1"
    ], timeout=15)
    # Normalize Annex B start codes, keeping all NAL payloads intact.
    pictures = []
    for unit in re.split(b"\x00\x00\x00?\x01", raw)[1:]:
        if unit[0] & 31 == 9:
            pictures.append(bytearray())
        pictures[-1].extend(b"\0\0\0\1" + unit)
    assert len(pictures) == 4
    for i, data in enumerate(pictures):
        (out / f"s{i}").write_bytes(data)


def validate(out):
    target = out / "joined.h264"
    data = target.read_bytes()
    expected = ["s0", "s1", "h0", "h2", "h3", "s2", "s3"]
    assert data == b"".join((out / name).read_bytes() for name in expected)
    raw = subprocess.check_output([
        "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "2",
        "-hwaccel", "none", "-f", "h264", "-i", target, "-fps_mode", "passthrough",
        "-pix_fmt", "yuv420p", "-f", "rawvideo", "pipe:1"
    ], timeout=15)
    assert len(raw) == 7 * 1382400
    numbers = [sum((raw[i * 1382400 + 32 * 1280 + 160 * j + 80] > 126) << j
                   for j in range(8)) for i in range(7)]
    assert numbers == [128, 129, 128, 130, 131, 130, 131]
    print("PASS offline replay", numbers, hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 4:
        sys.exit("usage: python3 tools/av_handover.py MANAGED_CAPTURE NEW_OUTPUT NEW_DB")
    source, out, db = (Path(x).resolve() for x in sys.argv[1:])
    if db.exists():
        sys.exit("use a fresh Blood database to execute the native replay")
    out.mkdir(mode=0o700)
    prepare(source, out)
    subprocess.run(["blood", "test", "--db", db, "--engine", "native", "pkgs/guest_media",
                    "-k", "FMVT replay:", "-k", "FMVT switch"],
                   env=dict(os.environ, FM_VT_REPLAY_DIR=str(out)), check=True, timeout=180)
    validate(out)
