"""Checks of real_time.py on made-up readings; no process."""
import contextlib
from fractions import Fraction
import io
import json
import random
import unittest

from real_time import CannotJudge, in_time, kept, told, zero_time

RATE = Fraction(30_000, 1001)


def seen(start, runs_at=RATE, late=lambda: 0.0, zero=100.0, seconds=2):
    """Readings from `start` on, each 5 to 9 ms after the last, of a show that began at `zero`."""
    def read():
        at = start
        while at < start + seconds:
            yield int((at - zero) * runs_at), at + late()
            at += random.uniform(0.005, 0.009)
    return read


class Fake:
    def __init__(self, frame, accepted, **more):
        self.raw = json.dumps(dict(frame=frame, destinations=[dict(kind="stream", id=1), dict(dict(kind="recorder", id=1, accepted=accepted), **more)]))

    def http(self, method, path):
        return 200, self.raw


class RealTime(unittest.TestCase):
    def setUp(self):
        random.seed(1)

    def off(self, seconds, **more):
        return in_time(zero_time(seen(101), RATE), lambda: zero_time(seen(101 + seconds, **more), RATE))

    def test_a_show_in_time_is_green_also_when_most_readings_are_late(self):
        self.assertLess(abs(self.off(3600)), 0.005)
        self.assertLess(abs(self.off(3600, late=lambda: random.choice((0.001, 0.02, 0.2, 0.4)))), 0.01)

    def test_a_show_at_30_or_as_much_too_slow_is_red_after_two_minutes_and_after_an_hour(self):
        for seconds in (120, 3600):
            with self.assertRaisesRegex(AssertionError, "too fast"):
                self.off(seconds, runs_at=Fraction(30))
            with self.assertRaisesRegex(AssertionError, "too slowly"):
                self.off(seconds, runs_at=RATE * 1000 / 1001)

    def test_a_show_that_was_busy_and_catches_up_is_green(self):
        zeros = iter((100.3, 100.2, 100.01))
        self.assertAlmostEqual(in_time(100.0, lambda: next(zeros)), 0.01)

    def test_uneven_readings_cannot_judge(self):
        turns = [0]

        def read():
            turns[0] += 1
            return seen(101, late=lambda: 0.1 * (turns[0] % 2))()
        with self.assertRaises(CannotJudge):
            zero_time(read, RATE)

    def test_a_lost_or_repeated_picture_cannot_judge_and_ends_with_77(self):
        self.assertEqual(kept(Fake(110, 11, dropped=0)), 100)
        self.assertEqual(kept(Fake(120, 21), 100), 100)
        for fake, first in ((Fake(110, 11, dropped=1), None), (Fake(110, 11, repeated=2), None), (Fake(120, 20), 100)):
            with self.assertRaises(CannotJudge):
                kept(fake, first)
            # Its words are kept out of the row's log, where they would be read as the row's own.
            with contextlib.redirect_stdout(io.StringIO()) as words, self.assertRaises(SystemExit) as end:
                told(lambda: kept(fake, first))
            self.assertEqual(end.exception.code, 77)
            self.assertRegex(words.getvalue(), "^NEEDS .*CANNOT JUDGE")
        with self.assertRaises(RuntimeError):
            kept(Fake(110, 0))


if __name__ == "__main__":
    unittest.main()
