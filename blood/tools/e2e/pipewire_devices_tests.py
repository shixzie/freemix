"""Clock comparisons only. No sound server, player or recorder is started."""
import contextlib
import io
import unittest

from pipewire_devices import loop_delay


class DeviceDelay(unittest.TestCase):
    def setUp(self):
        self.sent = [i * 0.4 for i in range(30)]
        self.heard = [s + (0.04 if i % 2 else 0.08) for i, s in enumerate(self.sent)]
        self.play = [(s - 0.01, 48 * (30 if i % 2 else 70)) for i, s in enumerate(self.sent)]
        self.capture = [(s + 0.01, 480) for s in self.sent]

    def judge(self):
        result = io.StringIO()
        with contextlib.redirect_stdout(result):
            loop_delay(self.sent, self.heard, dict(capture=self.capture, play=self.play))
        return result.getvalue()

    def test_trip_uses_its_own_report_and_ignores_drain(self):
        self.capture.append((self.sent[-1] + 0.1, 48_000))
        self.assertIn("median paired error 0.0 ms", self.judge())

    def test_equal_medians_do_not_hide_opposite_measurements(self):
        self.play = [(s, 4_800 - frames) for s, frames in self.play]
        with self.assertRaisesRegex(ValueError, "12 ms"):
            self.judge()

    def test_no_reuse_of_late_or_duplicate_clicks(self):
        del self.heard[14]
        self.heard.insert(14, self.heard[13] + 0.01)
        with self.assertRaisesRegex(ValueError, "missing or duplicate"):
            self.judge()

    def test_reports_have_to_stay_current(self):
        self.play = self.play[:12] + self.play[-2:]
        with self.assertRaisesRegex(ValueError, "stale latency from play"):
            self.judge()

    def test_capture_cannot_be_inferred_from_playback(self):
        self.capture.clear()
        with self.assertRaisesRegex(ValueError, "stale latency from capture"):
            self.judge()


if __name__ == "__main__":
    unittest.main()
