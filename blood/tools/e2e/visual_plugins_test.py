"""Exercise the recording judge without starting the show or any worker."""
import array
import contextlib
import io
import os
import unittest

os.environ.setdefault("FM_BIN", "")
os.environ.setdefault("FM_WORK", ".")
from visual_plugins import FPS, RATE, W, check_recalls, judge, judge_roles


def paint(video, n, x, rgb):
    i = 3 * (n * W + x)
    video[i:i + 3] = bytes(rgb)


def recording(first=0):
    video = bytearray([255]) * (90 * W * 3)
    audio = array.array("f")
    for n in range(90):
        end = (first + n + 1) * RATE * 1001 // FPS - first * RATE * 1001 // FPS
        level = 0.5 if n % 4 == 0 else 0.0
        audio.extend(array.array("f", [level, -level]) * (end - len(audio) // 2))
        if n < 6 or n == 68:
            continue
        paint(video, n, 40, (255, 255, 64 if n < 40 else 128))
        if n < 40 or n >= 65:
            paint(video, n, 120, (128 if n < 40 else 191, (first + n - 1) * 31 % 256, 0))
        paint(video, n, 190, (255, 255, 191))
        paint(video, n, 210, (0, 0, 191))
        paint(video, n, 280, (115, 128, 64) if (n - 1) % 4 == 0 else (51, 0, 64))
    return video, audio


class RecordedVisuals(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.video, cls.audio = recording()

    def test_warm_miss_plain_recovery(self):
        with contextlib.redirect_stdout(io.StringIO()):
            judge(self.video, self.audio)

    def test_nonzero_recorder_origin(self):
        with contextlib.redirect_stdout(io.StringIO()):
            judge(*recording(23), 23)

    def test_control_recall_preserves_sibling_routes(self):
        def layer(n, value):
            return {"layer": str(n), "modulation": {"visual": {"values": [{"index": 0, "millionths": value}]},
                                                    "routes": [{"target": "fx.0"}]}}
        before = [layer(2, 100), layer(3, 234), layer(1, 75)]
        after = [layer(2, 0), layer(3, 234), layer(1, 500000)]
        check_recalls(before, after)
        self.assertEqual(before[0], layer(2, 100))
        for bad in ([layer(2, 0), layer(3, 234), layer(1, 75)], [layer(2, 500000), layer(3, 234), layer(1, 0)]):
            with self.assertRaisesRegex(RuntimeError, "recall"):
                check_recalls(before, bad)
        after[1]["modulation"]["routes"].clear()
        with self.assertRaisesRegex(RuntimeError, "recall"):
            check_recalls(before, after)

    def test_source_to_fade(self):
        video = bytearray(145 * W * 3)
        first = 13
        for n in range(35):
            for x in (40, 280):
                paint(video, n, x, (128, (first + n - 1) * 31 % 256, 0))
        for n in range(42, 125):
            progress = round((n - 35) * 255 / 90)
            paint(video, n, 40, (128, (first + n - 2) * 31 % 256, progress))
            paint(video, n, 280, (0, 0, progress))
        with contextlib.redirect_stdout(io.StringIO()):
            judge_roles(video, first)
        for n, rgb, why in [(4, (128, 0, 0), "stale generator"), (61, (128, 0, 74), "stale mixer"),
                            (64, (128, (first + 62) * 31 % 256, 43), "wrong mixer progress"),
                            (144, (255, 255, 0), "finish")]:
            changed = video.copy()
            paint(changed, n, 40, rgb)
            if n == 64:
                paint(changed, n, 280, (0, 0, 43))
            with self.assertRaisesRegex(RuntimeError, why):
                judge_roles(changed, first)

    def test_stale_or_early_input(self):
        for stamp in (15, 17):
            changed = self.video.copy()
            paint(changed, 17, 120, (128, stamp * 31 % 256, 0))
            with self.assertRaisesRegex(RuntimeError, "generator frame 17"):
                judge(changed, self.audio)

    def test_wrong_audio_clock_or_extent(self):
        changed = self.video.copy()
        paint(changed, 17, 280, (51, 0, 64))
        with self.assertRaisesRegex(RuntimeError, "previous audio block"):
            judge(changed, self.audio)
        with self.assertRaisesRegex(RuntimeError, "audio extent"):
            judge(self.video, self.audio[:-4])

    def test_wrong_mixer_and_reused_picture(self):
        for x, rgb, why in [(210, (255, 255, 191), "mixer"), (120, (128, 71 * 31 % 256, 0), "generator")]:
            changed = self.video.copy()
            paint(changed, 72, x, rgb)
            with self.assertRaisesRegex(RuntimeError, why):
                judge(changed, self.audio)


if __name__ == "__main__":
    unittest.main()
