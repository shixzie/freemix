"""python3 -P tools/ci/test_sound_levels.py, from blood/. Made-up tones for tools/e2e/sound_levels.py; needs no machine."""
import array
import math
import os
import subprocess
import sys
import tempfile
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "e2e", "sound_levels.py")


class Levels(unittest.TestCase):
    def judge(self, channels, want, *percent, hole=0):
        """channels: for each one its tones, as (Hz, level)."""
        frames = 48000
        sound = array.array("f", bytes(4 * frames * len(channels)))
        for c, tones in enumerate(channels):
            for i in range(frames):
                if hole and 30000 <= i < 30000 + hole: continue
                sound[i * len(channels) + c] = sum(a * math.sin(2 * math.pi * f * i / 48000) for f, a in tones)
        with tempfile.NamedTemporaryFile(suffix=".f32") as f:
            f.write(sound.tobytes()); f.flush()
            done = subprocess.run([sys.executable, "-B", SCRIPT, f.name, str(len(channels)), repr(want), *map(str, percent)], capture_output=True, text=True)
        self.assertNotIn("Traceback", done.stderr)
        return done.returncode == 0

    def test_tones_of_a_corrected_queue_are_found(self):
        # 1004 and 1808 Hz leave nothing at 1000 and 1800 Hz.
        for real, name in ((1004, 1000), (996, 1000), (1808, 1800), (1792, 1800), (1804.5, 1800), (1809, 1800), (1791, 1800), (300.75, 300), (1000, 1000)):
            self.assertTrue(self.judge([[(real, .1)]], {0: {name: .1}}, 0.5), (real, name))

    def test_a_tone_further_off_is_not_taken_for_its_neighbour(self):
        for real, name in ((1010, 1000), (1822, 1800), (325, 300)):
            self.assertFalse(self.judge([[(real, .1)]], {0: {name: .1}}, 0.5), (real, name))

    def test_the_level_and_every_unwanted_tone_still_count(self):
        self.assertFalse(self.judge([[(1808, .09)]], {0: {1800: .1}}, 0.5))
        self.assertFalse(self.judge([[(1808, .1), (1205, .002)]], {0: {1800: .1}}, 0.5))
        self.assertFalse(self.judge([[(1808, .1)]], {}, 0.5))
        self.assertFalse(self.judge([[(1808, .1)]], {0: {1800: .1}}, 0.5, hole=256))
        self.assertTrue(self.judge([[(954, .1), (452, .1)], []], {0: {950: .1, 450: .1}}, 0.5))

    def test_without_the_percentage_nothing_is_wider_than_before(self):
        for real, good in ((1000, True), (1002.75, True), (1004, False), (1804.5, False)):
            self.assertEqual(self.judge([[(real, .1)]], {0: {1800 if real > 1500 else 1000: .1}}), good, real)


if __name__ == "__main__":
    unittest.main()
