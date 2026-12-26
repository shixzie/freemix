"""Verify four managed Program draws through the sibling worker and RTP loopback."""
import json
from pathlib import Path
import subprocess
import sys

from av_probe import wire_check


def verify(out):
    rows = [line.split() for line in (out / "managed.packets").read_text().splitlines()]
    for i, row in enumerate(rows):
        assert list(map(int, row[:3])) == [i, 77000 + i * 1000 // 30, i * 1000 // 30]
        assert row[3] == ("true" if i % 2 == 0 else "false")
    path = out / "managed.h264"
    wire_check((out / "managed.rtp").read_bytes(), path.read_bytes(), rows, 4, 2, 5)
    source = ["-threads", "1", "-protocol_whitelist", "file", "-f", "h264", "-i", "file:" + str(path)]
    info = subprocess.check_output(["ffprobe", "-v", "error", *source, "-show_streams", "-of", "json"], timeout=10)
    stream, = json.loads(info)["streams"]
    assert (stream["width"], stream["height"], stream["pix_fmt"]) == (1280, 720, "yuv420p")
    assert stream["profile"] == "Constrained Baseline" and stream["level"] == 31
    assert stream["chroma_location"] == "left" and stream["color_range"] == "tv"
    assert all(stream[k] == "bt709" for k in ("color_space", "color_transfer", "color_primaries"))
    decoded = subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-hwaccel", "none",
                                       "-c:v", "h264", *source, "-fps_mode", "passthrough", "-pix_fmt", "yuv420p",
                                       "-f", "rawvideo", "pipe:1"], timeout=10)
    original = (out / "managed.i420").read_bytes()
    assert len(original) == len(decoded) == 4 * 1382400
    for i in range(4):
        start = i * 1382400
        for data in (original, decoded):
            bits = [data[start + 32 * 1280 + 160 * j + 80] > 126 for j in range(8)]
            assert sum(bit << j for j, bit in enumerate(bits)) == i + 128
        errors = []
        for offset, size in [(0, 921600), (921600, 230400), (1152000, 230400)]:
            at = start + offset
            errors.append(sum(abs(a - b) for a, b in zip(original[at:at+size], decoded[at:at+size])) / size)
        print("draw", i, "mean absolute Y/U/V errors", errors)
        assert max(errors) < 3
        # A centred box filter would have Cr=16 at column 320; the
        # horizontal [1,2,1] filter at the left pixel gives 72.
        for offset, expected in [(921600, [102, 141, 154]), (1152000, [240, 72, 16])]:
            at = start + offset + 180 * 640 + 319
            assert list(original[at:at+3]) == expected
            edge = list(decoded[at:at+3])
            print("decoded edge", edge, "reference", expected)
            assert max(abs(a - b) for a, b in zip(edge, expected)) <= 18


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 3:
        sys.exit("usage: python3 tools/av_managed.py PROBE NEW_OUTPUT_DIRECTORY (assertions required)")
    probe, output = (Path(arg).resolve() for arg in sys.argv[1:])
    output.mkdir(mode=0o700)
    subprocess.run([probe, "--managed", output], stdin=subprocess.DEVNULL, check=True, timeout=30)
    verify(output)
