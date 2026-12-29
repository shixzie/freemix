"""The judges of modulation_targets.py on made-up pictures; no process. modulation_targets.sh runs this first."""
from fractions import Fraction
import random
import unittest

import modulation_targets as m
from real_time import CannotJudge

FAST, HALF = Fraction(60_000, 1_001), Fraction(30_000, 1_001)
FRAMES = range(1000, 1300)
ZERO = 33


def spoiled(picture, x, y):
    out = bytearray(picture)
    out[3 * (y * m.W + x)] ^= 1
    return bytes(out)


class Scenes(unittest.TestCase):
    def test_every_value_by_hand_is_a_picture_of_its_own_and_inside_its_layer(self):
        for part, make in m.PARTS.items():
            targets = make()
            for row in targets:
                worths = {m.worth(m.share(row[3], row[2]), value, row[2]) for value in m.VALUES}
                self.assertTrue(len(worths) >= 3 or ".flip." in row[0], row[0])
            made, _ = m.scenes(part, targets)
            self.assertEqual(len(made), 1 + len(m.VALUES) if targets else 1)
            for layer in (one for scene in made for one in scene["layers"]):
                crop, mask = layer["crop"], layer.get("mask")
                self.assertTrue(crop["width"] > 0 and crop["x"] + crop["width"] <= m.W and crop["y"] + crop["height"] <= m.H, layer)
                self.assertTrue(mask is None or mask["x"] + mask["width"] <= crop["width"] and mask["y"] + mask["height"] <= crop["height"], layer)


class Targets(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        made = random.Random(1)
        cls.names = [row[0] for row in m.place_targets()]
        cls.by_value = [made.randbytes(m.W * m.H * 3) for _ in m.VALUES]
        cls.good = [cls.by_value[m.step_of(n, FAST)] for n in FRAMES]

    def judge(self, pictures, by_value=None):
        m.judge_targets(self.names, iter(pictures), FRAMES, by_value or self.by_value, FAST)

    def red(self, words, *more):
        with self.assertRaisesRegex(RuntimeError, words):
            self.judge(*more)

    def test_the_right_pictures_are_green(self):
        self.judge(self.good)

    def test_one_frame_late_or_early_or_standing_is_red(self):
        for by in (-1, 1):
            self.red("are not what", [self.by_value[m.step_of(n + by, FAST)] for n in FRAMES])
        self.red("are not what", [self.by_value[0]] * len(FRAMES))

    def test_one_code_in_one_picture_is_red_and_names_its_place(self):
        x, y = m.cell(9)
        self.red("^1 of 300 .*: %s in 1, first in frame 1050$" % self.names[9], self.good[:50] + [spoiled(self.good[50], x + 30, y + 30)] + self.good[51:])
        self.red("the space between the cells in 1", self.good[:50] + [spoiled(self.good[50], 1, m.CELL_H * 3 + 1)] + self.good[51:])

    def test_values_that_look_the_same_prove_nothing(self):
        self.red("this proves nothing", [self.by_value[0]] * len(FRAMES), self.by_value[:1] * len(self.by_value))


class Curves(unittest.TestCase):
    def setUp(self):
        self.exact = [m.expected_grey(row, FRAMES, FAST, ZERO) for _, row in m.CURVES]

    def judge(self, columns):
        m.judge_curves([[round(v) for v in row] for row in zip(*columns)], FRAMES, FAST, ZERO)

    def test_the_formula_itself_is_green(self):
        self.judge(self.exact)

    def test_each_curve_alone_is_red_one_frame_late_and_two_percent_too_low(self):
        for j, (name, _) in enumerate(m.CURVES):
            column = self.exact[j]
            for wrong in ([column[0]] + column[:-1], [v * 0.98 for v in column], [column[0]] * len(column)):
                with self.assertRaisesRegex(RuntimeError, "the curve %s " % name):
                    self.judge(self.exact[:j] + [wrong] + self.exact[j + 1:])


class Helper(unittest.TestCase):
    def points(self, behind):
        return [(round(m.VALUES[m.step_of(n - behind, HALF)] * 255 / m.ONE), 0, 64) for n in FRAMES]

    def test_one_frame_behind_is_green_also_with_some_plain_pictures(self):
        plain = [(255, 255, 255)] * 20
        self.assertEqual(m.judge_helper(plain + self.points(1)[20:], FRAMES, HALF), (280, 20))

    def test_any_other_frame_is_red(self):
        for behind in (0, 2):
            with self.assertRaisesRegex(RuntimeError, "not the fill of the frame before"):
                m.judge_helper(self.points(behind), FRAMES, HALF)

    def test_mostly_plain_cannot_judge_but_a_wrong_value_among_them_is_red(self):
        few = [(255, 255, 255)] * 160 + self.points(1)[160:]
        with self.assertRaises(CannotJudge):
            m.judge_helper(few, FRAMES, HALF)
        with self.assertRaises(RuntimeError):
            m.judge_helper(few[:-1] + [(few[-1][0] ^ 64, 0, 64)], FRAMES, HALF)


if __name__ == "__main__":
    unittest.main()
