"""Small, process-free checks of the SW-012 capture judge and test card."""
import io
import math
import unittest
from array import array
from dataclasses import replace

from output_routes import Clock, FPS, HOUR, QUICK, RATE, SAMPLE, compare, marker, measure, picture
from output_routes_daemon import card_rows, routes

COUNT = (QUICK + 1) * FPS


def sources(tick, overlay=True):
    bits = marker(tick)
    clean = [bytes(230 if b else 20 for b in bits[x:x + 8]) for x in range(0, 48, 8)]
    decorated = list(clean)
    if overlay:
        decorated[0] = clean[0][:7] + b"\xff"
    return decorated, [row[::-1] for row in clean], clean, clean[::-1]


def grid(a, b, c, d):
    return [x + y for x, y in zip(a + c, b + d)]


def enlarge(tile):
    return [bytes(v for p in row for v in (p, p)) for row in tile for _ in range(2)]


def image(slot, tick, overlay=True, stale=False):
    on, preview, clean, vertical = sources(tick, overlay)
    wall = grid(on, preview, clean, sources(tick - 1)[3] if stale else vertical)
    images = [enlarge(enlarge(on)), enlarge(enlarge(preview)), enlarge(wall),
              grid(wall, enlarge(on), enlarge(clean), enlarge(preview))]
    return b"".join(images[slot - 1])


def sound(slot, shift=0, wrong=False, swap=False):
    # One independently constructed second of PCM, repeated over the capture.
    audio = array("h", [0] * (2 * SAMPLE))
    for channel, hz in enumerate((1500, 1000) if swap else (1000, 1500)):
        if not wrong and (slot == 4 or slot == 2 and channel == 0):
            continue
        gain = 8000 if slot == 3 and not wrong else 4000
        for k in range(SAMPLE // 100):
            audio[2 * (k + shift) + channel] = round(gain * math.sin(math.tau * k * hz / SAMPLE))
    return audio.tobytes() * (COUNT // FPS)


def trace(slot, first=0, shift=0, wrong=False, swap=False, stuck=False):
    video = b"".join(image(slot, first + (i - 1 if stuck and i == 15 else i)) for i in range(COUNT))
    audio = sound(slot, shift, wrong, swap)
    start = first * (SAMPLE // FPS) * 4
    clock = Clock(0, 0, COUNT, RATE * (COUNT // FPS))
    return measure(slot, clock, io.BytesIO(video), io.BytesIO(audio[start:] + audio[:start]))


class OutputRoutes(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.good = [trace(s) for s in range(1, 5)]

    def test_full_nested_counter_at_hour_boundary(self):
        for tick in (0, 29, 30, FPS * HOUR - 1, FPS * HOUR, (1 << 18) - 1):
            for slot in (1, 2, 3, 4):
                self.assertEqual(picture(image(slot, tick), slot, 0), tick)
            self.assertEqual(len(b"".join(card_rows(tick))), 320 * 180)
        with self.assertRaises(ValueError):
            marker(1 << 18)

    def test_unequal_clocks_and_missing_frames(self):
        for kind, n in (("video", 0), ("audio", 1600)):
            clock = Clock()
            clock.observe(kind, 1_000_000, n)
            clock.observe(kind, 1_033_000, n)
            with self.assertRaises(ValueError):
                clock.observe(kind, 1_100_000, n)
        with self.assertRaises(ValueError):
            Clock(0, 33_333, 30, RATE).check()
        with self.assertRaises(ValueError):
            Clock(0, 0, 30, RATE - RATE // FPS).check()
        with self.assertRaisesRegex(ValueError, "expected counter"):
            trace(1, stuck=True)

    def test_tiles_are_not_interchangeable(self):
        for raw, slot in [(image(1, 14), 2), (image(2, 14), 1), (image(4, 14, stale=True), 4),
                          (image(3, 14, overlay=False), 3), (image(4, 14)[:-1], 4), (bytes([128]) * 768, 4)]:
            with self.assertRaises(ValueError):
                picture(raw, slot, 0)

    def test_sound_identity_and_silence(self):
        for args in [dict(slot=1, swap=True), dict(slot=2, wrong=True), dict(slot=4, wrong=True),
                     dict(slot=3, shift=SAMPLE // 60)]:
            with self.assertRaises(ValueError):
                trace(**args)
        for bad in (trace(3, shift=10), trace(3, wrong=True)):
            with self.assertRaises(ValueError):
                compare([*self.good[:2], bad, self.good[3]], QUICK)

    def test_quiet_edges_are_checked_on_the_silent_wall(self):
        for at in (0, -2):
            pcm = bytearray(sound(4))
            pcm[at] = 255
            clock = Clock(0, 0, COUNT, RATE * (COUNT // FPS))
            video = io.BytesIO(b"".join(image(4, i) for i in range(COUNT)))
            with self.assertRaisesRegex(ValueError, "unexpected sound"):
                measure(4, clock, video, io.BytesIO(pcm))

    def test_shared_clock_is_stricter_than_adapter_warmup(self):
        report = compare(self.good, QUICK)
        self.assertEqual(report["common_frames"], COUNT)
        self.assertEqual(report["pulses"], COUNT // FPS)
        shifted = [trace(1, first=1), *self.good[1:]]
        with self.assertRaisesRegex(ValueError, "skew"):
            compare(shifted, QUICK)
        self.assertEqual(compare(shifted, QUICK, independent_start=True)["common_frames"], COUNT - 1)
        with self.assertRaisesRegex(ValueError, "timestamps"):
            compare([replace(self.good[0], video_us=33_333), *self.good[1:]], QUICK)
        with self.assertRaisesRegex(ValueError, "common frames"):
            compare(self.good, HOUR)

    def test_fixture_routing_and_signal_separation(self):
        project = dict(settings=dict(video={}), main_mix={}, automix={}, audio_buses=[], inputs=[dict(id=dict(value=1))],
                       input_audio_strips=[dict(state=dict(sends=dict(master=True)))])
        routes(project, True)
        self.assertEqual(project["settings"]["video"]["dims"], dict(width=1920, height=1080))
        plans = project["logical_outputs"]
        self.assertEqual([p["output"]["value"] for p in plans], [1, 2, 3, 4])
        self.assertEqual(plans[3]["source"]["MultiView"]["cells"][0]["Output"]["slot"], 3)
        self.assertEqual(plans[2]["audio"]["Bus"]["bus"]["value"], 103)
        self.assertEqual(plans[0]["overlays"]["Channels"]["channels"], [1])
        strips = [s["state"] for s in project["input_audio_strips"]]
        self.assertTrue(strips[1]["sends"]["master"])
        self.assertFalse(strips[2]["sends"]["master"])
        self.assertEqual(strips[2]["balance"], 10_000)


if __name__ == "__main__":
    unittest.main()
