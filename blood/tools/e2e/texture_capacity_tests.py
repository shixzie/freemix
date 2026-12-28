"""In-memory tests of the HAP rehearsal judge. No codec, device or daemon."""
import unittest
from dataclasses import replace

from schedule_media import CELL, W, header_cells, picture, read_header
from texture_capacity import CELLS, COUNT, FULL, PLAYER, QUICK, WINDOW, judge, marker, stage


def snapshot(layers, size=FULL, forecast=True):
    w, h, fps = size
    end = (layers - 3) * WINDOW
    values = {"sustained": layers, "work_p99": (layers + 1) * 1500}
    if layers == 5 and forecast:
        values.update(marginal=1500, estimate=6)
    rows = [dict(metric=f"texture.{name}", subject=f"HAP {w}x{h} {fps}/1", value=n,
                 unit="microseconds" if name in ("work_p99", "marginal") else "count") for name, n in values.items()]
    rows += [dict(metric="show.skipped", value=0), dict(metric="show.late", value=0)]
    media = dict(frame=end + 10, destinations=[dict(kind="recorder", id=1, accepted=end)],
                 inputs=[dict(input=PLAYER + layer, kind="media", state="playing", position_ms=(end - 1 + layer) * 1000 // fps)
                         for layer in range(1, COUNT + 1)])
    return rows, media


class Rehearsal(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.stages = [stage(n, FULL, *snapshot(n)) for n in (4, 5, 6)]
        cls.raw = bytearray()
        cls.pts = []
        for i in range(3 * WINDOW):
            cls.pts.append(round(i / 60, 3))
            for layer in range(1, COUNT + 1):
                pixels = marker(layer, i + layer)
                offset = (layer - 1) * CELLS * 4
                active = pixels[offset:offset + CELLS * 4]
                if any(pixels[:offset]) or any(pixels[offset + CELLS * 4:]):
                    raise AssertionError("nontransparent background")
                cls.raw.extend(active[::4] if layer <= 4 + i // WINDOW else bytes(CELLS))

    def test_legacy_clip_header_keeps_exact_band_and_thresholds(self):
        image = picture(7, 213)
        bits = header_cells(7, 213)
        self.assertEqual(image[:W], b"".join(bytes([235 if b else 16]) * CELL for b in bits))
        self.assertEqual(read_header(image[:W:CELL]), (7, 213))
        for ambiguous in (70, 128, 185):
            self.assertIsNone(read_header([ambiguous, *image[CELL:W:CELL]]))

    def test_exact_nominal_recording_and_separate_origins(self):
        self.assertEqual(judge(self.raw, self.pts, 60, self.stages), 360)
        self.assertEqual(self.stages[0].offsets, (1, 2, 3, 4, 5, 6))

    def test_duplicate_held_dropped_and_corrupt_bands_fail(self):
        for at, layer, source, ordinal in [(285, 6, 6, 290), (350, 3, 3, 354), (129, 5, 1, 130), (241, 6, 0, 0)]:
            raw = self.raw.copy()
            start = (at * COUNT + layer - 1) * CELLS
            raw[start:start+CELLS] = bytes((bit * 255 for bit in header_cells(source, ordinal))) if source else bytes(CELLS)
            with self.assertRaises(ValueError):
                judge(raw, self.pts, 60, self.stages)
        raw = self.raw.copy()
        raw[4] = 130
        with self.assertRaises(ValueError):
            judge(raw, self.pts, 60, self.stages)

    def test_sixth_layer_cannot_already_be_visible_during_forecast(self):
        raw = self.raw.copy()
        at = (239 * COUNT + 5) * CELLS
        raw[at:at+CELLS] = bytes(bit * 255 for bit in header_cells(6, 245))
        with self.assertRaises(ValueError):
            judge(raw, self.pts, 60, self.stages)

    def test_ambiguous_forecast_fails_operator_run(self):
        with self.assertRaises(ValueError):
            stage(5, FULL, *snapshot(5, forecast=False))
        self.assertIsNone(stage(5, QUICK, *snapshot(5, QUICK, False)).estimate)
        for metric, bad in [("texture.estimate", 7), ("texture.marginal", 8000), ("texture.work_p99", 16000)]:
            rows, media = snapshot(5)
            next(row for row in rows if row["metric"] == metric)["value"] = bad
            with self.assertRaises(ValueError):
                stage(5, FULL, rows, media)

    def test_changed_reader_holes_repeats_and_shed_fail(self):
        rows, media = snapshot(4)
        for change in [dict(shedding=dict(step=1)), dict(inputs=media["inputs"][:-1]),
                       dict(destinations=[dict(media["destinations"][0], repeated=1)])]:
            with self.assertRaises(ValueError):
                stage(4, FULL, rows, dict(media, **change))
        for change in [dict(origin=7), dict(offsets=(0,) * 6), dict(counters=(1, 0, 0)), dict(accepted=350)]:
            with self.assertRaises(ValueError):
                judge(self.raw, self.pts, 60, [*self.stages[:2], replace(self.stages[-1], **change)])

    def test_partial_picture_or_clock_slip_fails(self):
        pts = self.pts.copy()
        pts[160] += 0.01
        for raw, times in [(self.raw[:-1], self.pts), (self.raw, pts), (self.raw[:-192], self.pts[:-1])]:
            with self.assertRaises(ValueError):
                judge(raw, times, 60, self.stages)


if __name__ == "__main__":
    unittest.main()
