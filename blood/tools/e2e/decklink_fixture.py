"""Shared, local-only connector table and RGBA overlay for adapter tests."""
import json
import shutil
import struct
import zlib
from pathlib import Path

WIDTH, HEIGHT = 320, 180


def png(path, at):
    def chunk(k, d):
        return struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))

    rows = b"".join(b"\0" + b"".join(bytes(at(x, y)) for x in range(WIDTH)) for y in range(HEIGHT))
    header = struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 6, 0, 0, 0)
    Path(path).write_bytes(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def standin(cards, outputs, inputs=None):
    root = Path(cards)
    root.mkdir()
    tool = root / "ffmpeg"
    shutil.copy(Path(__file__).with_name("decklink_standin.py"), tool)
    tool.chmod(0o755)
    table = dict(inputs or {})
    for name in outputs:
        table[name] = {"words": "Stand-in " + name, "in": False, "color": "black"}
    (root / "cards.json").write_text(json.dumps(table))
    return tool
