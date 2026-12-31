"""The judge of helper_sound.py on made-up pictures and made-up sound; no process. helper_sound.sh runs this first."""
import array
from fractions import Fraction
import math
import os
import unittest

os.environ.setdefault("FM_BIN", ".")
os.environ.setdefault("FM_WORK", ".")
import helper_sound as h
from real_time import CannotJudge

FAST, HALF = Fraction(60_000, 1_001), Fraction(30_000, 1_001)
FIRST, COUNT, SKEW = 37, 160, 12_345     # a recording that begins somewhere in the sound
PLAIN = [(255, 255, 255)] * h.STRIPES


def sound(rate):
    samples = h.cycle()
    need = h.boundaries(FIRST, COUNT, rate)[-1]
    return array.array("f", (samples[2 * ((n + SKEW) % h.CYCLE) + side] for n in range(need) for side in (0, 1)))


def painted(values, attack=0.0):
    grey = lambda v: (round(255 * v),) * 3
    row = [grey(values.get(n, attack)) for n in range(h.STRIPES)]
    row[0] = row[63] = (0, 0, 255)
    return row


class Judge(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.heard = h.Heard(sound(HALF), HALF, FIRST, COUNT)
        cls.frames = range(20, COUNT)
        cls.good = {gain: cls.rows(gain) for gain in (1, 2)}

    @classmethod
    def rows(cls, gain, late=1):
        return [painted(cls.heard.stripes(max(0, n - late), gain)) for n in range(COUNT)]

    def judge(self, rows, gain=1, frames=None, heard=None):
        return h.judge("test", rows, heard or self.heard, frames or self.frames, gain)

    def red(self, words, rows, gain=1):
        with self.assertRaisesRegex(RuntimeError, words):
            self.judge(rows, gain)

    def changed(self, stripe, value, only=None, gain=1):
        return [row if only is not None and n != only else row[:stripe] + [(round(value(row[stripe][0])),) * 3] + row[stripe + 1:] for n, row in enumerate(self.good[gain])]

    def test_right_pictures_are_green_at_both_gains(self):
        for gain in (1, 2):
            drawn, plain, clicks, silent = self.judge(self.good[gain], gain)
            self.assertEqual((drawn, plain), (len(self.frames), 0))
            self.assertTrue(clicks >= 6 and silent >= 10, (clicks, silent))

    def test_the_faster_show_is_green_too(self):
        heard = h.Heard(sound(FAST), FAST, FIRST, COUNT)
        rows = [painted(heard.stripes(max(0, n - 1), 2)) for n in range(COUNT)]
        self.assertEqual(self.judge(rows, 2, heard=heard)[0], len(self.frames))

    def test_program_in_place_of_the_bus_is_red(self):
        self.red("level in", self.good[1], 2)
        self.red("level in", self.good[2], 1)

    def test_one_picture_late_or_early_or_standing_is_red(self):
        for late in (0, 2):
            self.red("4[0-9] kinds of readings are wrong", self.rows(1, late=late))
        self.red("4[0-9] kinds of readings are wrong", [self.good[1][30]] * COUNT)

    def test_each_reading_is_looked_at(self):
        for stripe in [h.LEVEL, h.ENVELOPE, h.ATTACK, h.SIZED, *range(h.BANDS, h.WAVEFORM + h.WAVES)]:
            self.red(h.name_of(stripe) + " in 1, first in picture 50", self.changed(stripe, lambda v: (v + 128) % 256, only=50))

    def test_five_percent_too_little_is_red(self):
        for stripe in (h.LEVEL, h.ENVELOPE, h.BANDS + 5):
            self.red(h.name_of(stripe), self.changed(stripe, lambda v: v * 0.95, gain=2), 2)

    def test_two_bands_that_change_places_are_red(self):
        rows = [row[:h.BANDS + 2] + [row[h.BANDS + 3], row[h.BANDS + 2]] + row[h.BANDS + 4:] for row in self.good[1]]
        self.red("the tone of 562.5 Hz|band 2", rows)

    def test_the_tone_alone_names_its_band(self):
        """The arithmetic of the bands could be wrong in the same way twice. The tone that was played could not."""
        seen = set()
        for n, step in enumerate(self.heard.steps):
            if step is None or step < 2:
                continue
            values = self.heard.stripes(n, 1)
            bands = [values[h.BANDS + i] for i in range(8)]
            self.assertEqual(bands.index(max(bands)), step - 2)
            self.assertAlmostEqual(math.sqrt(sum(b * b for b in bands)), values[h.LEVEL], delta=0.01)
            seen.add(step - 2)
        self.assertEqual(seen, set(range(8)))

    def test_silence_reads_nothing_and_the_click_is_one_attack(self):
        silent = [n for n, step in enumerate(self.heard.steps) if step == 0]
        self.assertGreater(len(silent), 5)
        for n in silent:
            values = self.heard.stripes(n, 2)
            self.assertEqual(max(values[s] for s in range(h.BANDS, h.WAVEFORM)) + values[h.LEVEL] + values.get(h.ENVELOPE, 0), 0)
        cycles = len(sound(HALF)) // 2 / h.CYCLE
        self.assertAlmostEqual(len(self.heard.attacks[1]), 2 * cycles, delta=2)

    def test_a_helper_that_misses_its_turn_is_plain_and_too_many_cannot_judge(self):
        rows = [PLAIN if n % 3 == 0 else row for n, row in enumerate(self.good[1])]
        self.assertGreater(self.judge(rows)[1], 40)
        with self.assertRaises(CannotJudge):
            self.judge([row if n % 3 == 0 else PLAIN for n, row in enumerate(self.good[1])])
        with self.assertRaises(CannotJudge):
            self.judge([PLAIN] * COUNT)

    def test_a_wrong_reading_is_red_however_few_were_drawn(self):
        rows = [PLAIN] * COUNT
        rows[50] = self.changed(h.LEVEL, lambda v: v + 40, only=50)[50]
        self.red("level in 1", rows)

    def test_something_else_than_the_two_pictures_is_red(self):
        rows = list(self.good[1])
        rows[60] = [(0, 0, 0)] * h.STRIPES
        self.red("picture 60 is neither", rows)

    def test_a_sound_of_another_length_is_red(self):
        with self.assertRaisesRegex(RuntimeError, "samples for"):
            h.Heard(sound(HALF)[:-200], HALF, FIRST, COUNT)


if __name__ == "__main__":
    unittest.main()
