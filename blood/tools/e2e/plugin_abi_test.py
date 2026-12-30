"""Small standalone check of the independent worker. No daemon or device."""
from pathlib import Path
import struct
import subprocess
import sys


WORKER = Path(__file__).with_name("fmpi_delay.py")
EDITOR_MARKER = WORKER.resolve().with_name("editor-opened")


def frame(serial, body):
    return b"FMPI\x01" + struct.pack("<QI", serial, len(body)) + body


def setup(gain, state=b"R", budget=37):
    return (b"\x06" + struct.pack("<IIII", 48000, 4096, budget, 7)
            + b"\x11\x00test.stereo.delay\x01\x00\x00\x00" + state
            + b"\x01\x00\x04\x00left" + struct.pack("<f", gain))


def exercise(data, expected=0):
    child = subprocess.run([sys.executable, "-I", "-B", WORKER, "--mode", "native"],
                           input=data, capture_output=True, timeout=5)
    assert child.returncode == expected, (child.returncode, child.stderr[:300])
    return child.stdout


def check():
    hello = frame(81, b"\x01\x01\x00\x03\x00")
    ready = frame(81, b"\x10")
    impulse = struct.pack("<ff", 0.5, -0.125)
    accepted = b"\x12\x06\x01\x0a\x00\x00\x00latency 37"
    refused = b"\x12\x06\x00\x0d\x00\x00\x00invalid setup"
    editor_reply = b"\x12\x08\x01\x0d\x00\x00\x00editor-opened"
    requests = [setup(0.5), b"\x07" + impulse + bytes(35 * 8), setup(0.8, b"X"), setup(0.5, budget=36),
                b"\x07" + impulse + bytes(8), setup(0.25, b"N"), b"\x07" + impulse + bytes(37 * 8)]
    responses = [accepted, b"\x13" + struct.pack("<I", 72) + bytes(36 * 8), refused, refused,
                 b"\x13" + struct.pack("<I", 4) + bytes(8) + struct.pack("<ff", 0.25, 0.125), accepted,
                 b"\x13" + struct.pack("<I", 76) + bytes(35 * 8) + struct.pack("<ff", 0.25, 0.125)
                 + bytes(8) + struct.pack("<ff", 0.125, -0.125)]
    actual = exercise(hello + b"".join(frame(i, req) for i, req in enumerate(requests, 82)))
    assert actual == ready + b"".join(frame(i, reply) for i, reply in enumerate(responses, 82))
    assert exercise(hello + frame(82, setup(0.75)) + frame(83, b"\x07" + bytes(4096 * 8))) == (
        ready + frame(82, accepted) + frame(83, b"\x13" + struct.pack("<I", 8192) + bytes(4096 * 8)))
    if EDITOR_MARKER.exists():
        EDITOR_MARKER.unlink()
    try:
        assert exercise(hello + frame(82, b"\x08")) == ready + frame(82, editor_reply)
        assert EDITOR_MARKER.exists()
        assert exercise(hello + frame(82, setup(0.75)) + frame(83, b"\x08") + frame(84, b"\x07" + bytes(4096 * 8))) == (
            ready + frame(82, accepted) + frame(83, editor_reply)
            + frame(84, b"\x13" + struct.pack("<I", 8192) + bytes(4096 * 8)))
        assert EDITOR_MARKER.exists()
    finally:
        if EDITOR_MARKER.exists():
            EDITOR_MARKER.unlink()
    exercise(hello + frame(82, b"\x08\x00"), 2)
    assert not EDITOR_MARKER.exists()
    exercise(frame(81, b"\x01\x01\x00\x02\x00"), 2)
    for bad in (hello[:-1], hello + hello, hello + frame(82, b"\x07" + impulse),
                hello + frame(82, setup(0.5)) + frame(83, b"\x07" + bytes(4097 * 8))):
        exercise(bad, 2)
    print("PASS independent FMPI worker with 37-sample delay, retained state on rejection, editor hook and bounded stereo blocks")


if __name__ == "__main__":
    check()
