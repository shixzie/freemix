"""Exercise the judge of visual_slow.py on painted recordings, without the show or any worker."""
import contextlib
import io
import os
import unittest

os.environ.setdefault("FM_BIN", "")
os.environ.setdefault("FM_WORK", ".")
import visual_slow as v

SLOW = dict(before=10, off=100, on=200, back=320)
EDIT = dict(away=330, end=420)


def recording():
    raw = bytearray(v.W * 3 * 420)
    for n in range(420):
        scene = n < 325 or n >= 335
        if not scene:
            raw[3 * v.W * n:3 * v.W * (n + 1)] = bytes(v.GREY) * v.W
            continue
        paint(raw, n, 0, v.PLAIN if 80 <= n < 255 else v.HEAVY)
        paint(raw, n, 1, v.CALM)
        paint(raw, n, 2, v.PLAIN if n == 335 else v.OLD if n < 350 else v.NEW)
    return raw


def paint(raw, n, layer, rgb):
    i = 3 * (v.W * n + v.CENTRES[layer])
    raw[i:i + 3] = bytes(rgb)


class Judge(unittest.TestCase):
    def setUp(self):
        self.raw = recording()

    def refuse(self, judge, at, words):
        with contextlib.redirect_stdout(io.StringIO()), self.assertRaisesRegex(RuntimeError, words):
            judge(self.raw, at)

    def test_a_good_recording_passes(self):
        with contextlib.redirect_stdout(io.StringIO()):
            v.judge_slow(self.raw, SLOW)
            v.judge_edit(self.raw, EDIT)

    def test_one_picture_of_an_effect_that_was_taken_off(self):
        paint(self.raw, 150, 0, v.HEAVY)
        self.refuse(v.judge_slow, SLOW, "1 of 94 pictures of an effect that had been taken off")

    def test_an_effect_that_never_comes_back(self):
        for n in range(200, 320):
            paint(self.raw, n, 0, v.PLAIN)
        self.refuse(v.judge_slow, SLOW, "did not come back")

    def test_an_effect_that_comes_back_too_early(self):
        for n in range(230, 255):
            paint(self.raw, n, 0, v.HEAVY)
        self.refuse(v.judge_slow, SLOW, "shown again after 30 pictures")

    def test_a_return_that_flickers(self):
        for n in range(256, 320, 2):
            paint(self.raw, n, 0, v.PLAIN)
        self.refuse(v.judge_slow, SLOW, "32 plain pictures after it came back")

    def test_three_plain_pictures_after_the_return_are_allowed(self):
        for n in (260, 280, 300):
            paint(self.raw, n, 0, v.PLAIN)
        with contextlib.redirect_stdout(io.StringIO()):
            v.judge_slow(self.raw, SLOW)

    def test_the_effect_beside_it_suffers(self):
        for n in range(100, 150):
            paint(self.raw, n, 1, v.PLAIN)
        self.refuse(v.judge_slow, SLOW, "260 of 310 pictures")

    def test_a_corrupt_picture(self):
        paint(self.raw, 90, 0, (9, 9, 9))
        self.refuse(v.judge_slow, SLOW, "something else")

    def test_the_replaced_edit_is_shown(self):
        paint(self.raw, 349, 2, v.SKIPPED)
        self.refuse(v.judge_edit, EDIT, "skipped")

    def test_the_old_shader_comes_back(self):
        paint(self.raw, 360, 2, v.OLD)
        self.refuse(v.judge_edit, EDIT, "came back")

    def test_a_gap_while_the_edit_is_taken_over(self):
        for n in range(346, 350):
            paint(self.raw, n, 2, v.PLAIN)
        self.refuse(v.judge_edit, EDIT, "4 plain pictures while")

    def test_no_change_on_the_air(self):
        for n in range(350, 420):
            paint(self.raw, n, 2, v.OLD)
        self.refuse(v.judge_edit, EDIT, "no change")


if __name__ == "__main__":
    unittest.main()
