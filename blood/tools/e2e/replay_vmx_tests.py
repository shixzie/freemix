"""Offline checks for the OR-016 judge. The VMX payload is opaque here.
The separate replay_vmx.sh exercise covers the codec, daemon and remount.
"""
import io
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

with patch("socket.socket", side_effect=AssertionError("network during judge import")):
    import replay_vmx as judge


# Build the files from the wire and storage layouts, independently of packets().
BODY = struct.pack("<4sIIIIfII", b"VMX1", 160, 96, 25, 1, 5 / 3, 18, 1) + b"opaque fixture picture"
RUNS = ((1, 2, 3, 4), (6, 7), (9, 10), (12, 13), (15, 16))
VALID = sum(RUNS, ())
NS = 40_000_000


def wire(kind, tick, data, metadata=b""):
    return struct.pack("<BBqHI", 1, kind, tick, len(metadata), len(data) + len(metadata)) + data + metadata


def picture(n, body=BODY):
    return wire(2, 7_010_019 + n * 400_000, body, f'<Frame i="{n}"/>\0'.encode())


def sound(n):
    return struct.pack("<ffff", n / 128, -1 / 8, 0, 1 / 2) * 1920


def seal(data):
    head = data.ljust(60, b"\0")
    return head + struct.pack("<I", judge.crc32c(head))


def changed(data, offset, fmt, value):
    # Reseal the header so a bad field must be caught on its merits.
    head = bytearray(data[:60])
    struct.pack_into("<" + fmt, head, offset, value)
    return bytes(seal(head)) + data[64:]


def pts(n):
    return 37_123 + (n - 1) * NS


def frame(n, video=None, pcm=None):
    video = video if video is not None else picture(n)
    pcm = pcm if pcm is not None else sound(n)
    seq = VALID.index(n) if n in VALID else 0
    fields = b"FMFRAM01" + struct.pack("<qII", pts(n), NS, 1920)
    fields += struct.pack("<QQQ", seq, 7_010_019 + n * 400_000, 0)
    fields += struct.pack("<III", judge.crc32c(video), judge.crc32c(pcm), len(video))
    return seal(fields) + video + pcm


def segment(numbers, index=1):
    head = seal(b"FMXRVMX1" + struct.pack("<QQQIIQQI", 3, index, 0, 160, 96, 11, 29, 4))
    tail = seal(b"FMXEND01" + struct.pack("<qQ", pts(numbers[-1]) + NS, len(numbers)))
    return head, b"".join(frame(n) for n in numbers), tail


class Packets(unittest.TestCase):
    def test_template_skips_control_and_strips_only_metadata(self):
        stream = wire(1, 0, b"<control/>") + wire(2, 42, BODY, b"<meta/>\0")
        self.assertEqual(judge.read_template(io.BytesIO(stream)), BODY)
        for bad in (stream[:-1], stream[:14], wire(2, 0, BODY[:32]), wire(2, 0, b"BAD!" + BODY[4:]),
                    struct.pack("<BBqHI", 1, 2, 0, 9, 8), struct.pack("<BBqHI", 1, 2, 0, 0, (16 << 20) + 1)):
            with self.subTest(length=len(bad)), self.assertRaises(AssertionError):
                judge.read_template(io.BytesIO(bad))

    def test_packets_preserve_omt_clock_metadata_planar_mask_and_interleaved_silence(self):
        malformed = {8: b"XXXX" + BODY[4:], 11: BODY[:35], 14: BODY[:24] + b"\x13\0\0\0" + BODY[28:]}
        for n in (1, 5, 8, 11, 14, 91):
            with self.subTest(n=n):
                video, audio, pcm = judge.packets(BODY, n)
                self.assertEqual(video, picture(n, malformed.get(n, BODY)))
                tick = 7_010_019 + n * 400_000 + (1 if n == 5 else 0)
                header = b"FPA1" + struct.pack("<5I", 48_000, 1920, 4, 0b1011, 0)
                planar = b"".join(struct.pack("<1920f", *([v] * 1920)) for v in (n / 128, -1 / 8, 1 / 2))
                self.assertEqual(audio, wire(4, tick, header + planar))
                self.assertEqual(pcm, sound(n))


class Scan(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.store = Path(tmp.name)
        self.media = self.store / "media"
        self.media.mkdir()

    def write(self, parts, index=1):
        path = self.media / f"c3-s{index}.fmr"
        path.write_bytes(b"".join(parts))
        return path

    def reject(self, reason, last=1):
        with self.assertRaisesRegex(AssertionError, reason):
            judge.scan(BODY, self.store, last)

    def test_valid_segments_and_torn_final_picture(self):
        self.assertEqual(judge.crc32c(b"123456789"), 0xE3069283)
        for i, run in enumerate(RUNS, 1):
            self.write(segment(run, i), i)
        saved = judge.scan(BODY, self.store, 16)
        self.assertEqual(sorted(saved), list(VALID))
        for seq, n in enumerate(VALID):
            self.assertEqual(saved[n][:2], (pts(n), seq))
        _, _, path, cut = saved.pop(16)
        self.assertEqual(cut, 64 + len(frame(15)) + 64 + len(picture(16)) // 2)
        with path.open("r+b") as f:
            f.truncate(cut)
        self.reject("camera packet", 16)
        self.write(segment((15,), 5), 5)
        self.assertEqual(judge.scan(BODY, self.store, 15), saved)

    def test_wrong_payloads_fail_even_with_corresponding_checksums(self):
        head, _, tail = segment((1,))
        changed_body = BODY[:-1] + b"!"
        for reason, bad in (("camera packet", frame(1, video=picture(1, changed_body))),
                            ("camera packet", frame(1, video=picture(2))),
                            ("PCM", frame(1, pcm=sound(2))),
                            ("PCM", frame(1, pcm=sound(1)[:8] + struct.pack("<f", 0.25) + sound(1)[12:]))):
            with self.subTest(reason=reason):
                self.write((head, bad, tail))
                self.reject(reason)

    def test_every_sender_gap_and_reordered_or_mixed_epoch_frames_are_rejected(self):
        for a, b in ((4, 6), (7, 9), (10, 12), (13, 15), (2, 1)):
            with self.subTest(a=a, b=b):
                self.write(segment((a, b)))
                self.reject("joined frames", 16)
        head, _, tail = segment((1, 2))
        self.write((head, frame(1), changed(frame(2), 40, "Q", 1), tail))
        self.reject("joined frames", 2)

    def test_missing_duplicate_and_forbidden_sender_frames(self):
        self.write(segment((1,)))
        self.reject("missing pictures", 2)
        for numbers in ((1, 1), (5,), (8,), (11,), (14,)):
            with self.subTest(numbers=numbers):
                self.write(segment(numbers))
                self.reject("sender timestamp", 16)

    def test_frame_clock_sequence_and_extent(self):
        head, _, tail = segment((1, 2))
        for offset, fmt, value, reason in (
            (8, "q", pts(1) + 100, "sender spacing"), (16, "I", NS - 1, "frame dimensions"),
            (20, "I", 1919, "frame dimensions"), (24, "Q", 5, "capture sequence"),
            (32, "Q", 7_410_020, "sender timestamp"), (48, "I", 0, "payload checksum"),
            (52, "I", 0, "payload checksum"), (56, "I", len(picture(1)) + 1, "frame dimensions"),
        ):
            with self.subTest(offset=offset):
                self.write((head, changed(frame(1), offset, fmt, value), frame(2), tail))
                self.reject(reason, 2)

    def test_framing_and_identity(self):
        head, body, tail = segment((1,))
        for parts, reason in (
            ((head[:-1],), "short replay block"), ((head, body), "short replay block"),
            ((head, body, tail, b"!"), "trailing bytes"), ((b"?" + head[1:], body, tail), "block checksum"),
            ((changed(head, 8, "Q", 4), body, tail), "file header"),
            ((changed(head, 32, "I", 96), body, tail), "file header"),
            ((changed(head, 40, "16s", bytes(16)), body, tail), "source identity"),
            ((head, changed(body, 0, "8s", b"BADFRAME"), tail), "frame header"),
            ((head, body, changed(tail, 8, "q", pts(1) + 2 * NS)), "end mark"),
            ((head, body, changed(tail, 16, "Q", 2)), "end mark"),
        ):
            with self.subTest(reason=reason):
                self.write(parts)
                self.reject(reason)
        self.write((head, body, tail))
        head, body, tail = segment((2,), 2)
        self.write((changed(head, 40, "Q", 77), body, tail), 2)
        self.reject("source identity", 2)


if __name__ == "__main__":
    unittest.main()
