"""Decode the trusted, locally reassembled libx264 test stream."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys

if not __debug__ or len(sys.argv) != 2:
    sys.exit("usage: python3 tools/av_x264.py CAPTURE.h264 (assertions required)")
source = Path(sys.argv[1]).resolve()
assert 0 < source.stat().st_size <= 90 * 524288
probe = json.loads(subprocess.check_output([
    "ffprobe", "-v", "error", "-f", "h264", "-show_entries",
    "stream=profile,level,width,height,pix_fmt,color_range,color_space,chroma_location:"
    "frame=key_frame,pkt_pos,pict_type", "-of", "json", source
], timeout=30))
stream, = probe["streams"]
print(stream)
assert stream["profile"] == "Constrained Baseline" and stream["level"] == 31
assert (stream["width"], stream["height"], stream["pix_fmt"]) == (1280, 720, "yuv420p")
frames = probe["frames"]
assert len(frames) == 90
assert [i for i, f in enumerate(frames) if f["key_frame"]] == [0, 30, 60]
assert all(f["pict_type"] == ("I" if i % 30 == 0 else "P") for i, f in enumerate(frames))
data = source.read_bytes()
offsets = [int(frames[i]["pkt_pos"]) for i in (0, 30, 60)] + [len(data)]
assert offsets[0] == 0
for second in range(3):
    part = data[offsets[second]:offsets[second + 1]]
    # Each decoder starts without the previous segment's parameter sets.
    stripe = subprocess.check_output([
        "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "1",
        "-f", "h264", "-i", "pipe:0", "-vf", "crop=1280:16:0:16,extractplanes=y",
        "-fps_mode", "passthrough", "-f", "rawvideo", "pipe:1"
    ], input=part, timeout=30)
    assert len(stripe) == 30 * 1280 * 16
    for i in range(30):
        start = i * 1280 * 16
        bars = [stripe[start + 80 + 160 * j] for j in range(8)]
        assert all(y < 80 or y > 170 for y in bars), bars
        assert sum((y > 170) << j for j, y in enumerate(bars)) == 128 + 30 * second + i
    print("decoded 30 ordinals from IDR", second * 30, "bits", len(part) * 8)
print("SHA256", hashlib.sha256(data).hexdigest())
