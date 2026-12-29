"""Exercise the judge of isf_reference.py on painted pictures, without a renderer."""
import base64
import json
import os
import tempfile
import unittest

import isf_reference as v

ALL = {leaf: [v.raw(wanted(n)) for n in v.PICTURES] for leaf, (_, wanted) in v.OWN.items()}


def moved(pixels, places, by):
    out = bytearray(pixels)
    for at in range(places):
        out[4 * at] = (out[4 * at] + by) % 256
    return bytes(out)


class Judge(unittest.TestCase):
    def test_every_file_of_our_own_moves_and_passes_when_both_are_right(self):
        for leaf, pictures in ALL.items():
            self.assertEqual(v.judge_own(leaf, v.OWN[leaf][1], pictures, pictures), [])
            still = leaf in ("chain.fs", "card.fs")
            self.assertEqual(len(set(pictures)), 1 if still else 3, leaf)

    def test_a_difference_names_who_is_right(self):
        wanted, good = v.OWN["order.fs"][1], ALL["order.fs"]
        early = [v.raw(wanted(n + 1)) for n in v.PICTURES]
        self.assertIn("picture 1: 2048 of 2048 places differ, right is FreeMix.", v.judge_own("order.fs", wanted, good, early)[0])
        self.assertIn("right is the other one.", v.judge_own("order.fs", wanted, early, good)[2])
        self.assertIn("both agree and neither is as expected", v.judge_own("order.fs", wanted, early, early)[1])

    def test_rounding_is_allowed_and_no_more(self):
        good = ALL["count.fs"][0]
        self.assertEqual(v.compare(good, moved(good, 2048, 3)), (0, ""))
        count, words = v.compare(good, moved(good, 1, 4))
        self.assertEqual((count, words), (1, "0,0 is (10, 20, 30, 255) here and (14, 20, 30, 255) there"))

    def test_an_upside_down_buffer_is_seen(self):
        good = ALL["walk.fs"][2]
        flipped = b"".join(good[y * 256:(y + 1) * 256] for y in reversed(range(32)))
        self.assertEqual(v.upright(base64.b64encode(flipped)), good)
        self.assertGreater(v.compare(good, flipped)[0], 1000)

    def test_a_published_file_may_differ_at_an_edge_only(self):
        good = ALL["walk.fs"][2]
        self.assertTrue(v.judge_set("a.fs", good, moved(good, 20, 90))[0])
        same, words = v.judge_set("a.fs", good, moved(good, 21, 90))
        self.assertFalse(same)
        self.assertIn("99.0% of the places agree", words)


class Wall(unittest.TestCase):
    def test_the_wall_is_named_as_it_is(self):
        real, counts = v.filters, {1: 1, 2: 1, 3: 2}
        v.filters = counts.get
        try:
            gpu = "chromium --type=gpu-process"
            self.assertIn("also the process that draws", v.wall(1, [(1, "chromium"), (3, gpu)], True, True))
            for processes in ([(2, gpu)], [(3, gpu), (2, gpu)], [(3, "chromium --type=renderer")]):
                self.assertIn("BUT NOT the process that draws", v.wall(1, processes, True, True))
            words = v.wall(1, [(3, gpu)], False, False)
            self.assertIn("WEAKER", words)
            self.assertIn("without Chromium's own sandbox", words)
        finally:
            v.filters = real
        self.assertGreaterEqual(v.filters(os.getpid()), 0)

    def test_the_digest_of_a_set_sees_names_and_bytes_and_follows_no_link(self):
        with tempfile.TemporaryDirectory() as folder:
            def put(name, text):
                with open(os.path.join(folder, name), "w") as out:
                    out.write(text)
                return v.digest(folder)
            seen = [put("a.fs", "1"), put("b.fs", "2"), put("b.fs", "3")]
            self.assertEqual(len(set(seen)), 3)
            os.symlink("/etc/passwd", os.path.join(folder, "c.fs"))
            self.assertEqual(v.digest(folder), seen[-1])


class Files(unittest.TestCase):
    def test_the_renderer_gets_the_picture_and_the_values_of_the_header(self):
        with tempfile.TemporaryDirectory() as folder:
            v.write_card(os.path.join(folder, "card.png"))
            text = """/*{"INPUTS":[{"NAME":"inputImage","TYPE":"image"},{"NAME":"on","TYPE":"bool","DEFAULT":1},
 {"NAME":"go","TYPE":"event"}], "IMPORTED":{"card":{"PATH":"./card.png"}}}*/ void main() {}"""
            order, role, leaves = v.job(text, None, folder)
            self.assertEqual((role, leaves, order["values"]), ("effect", ["card.png"], [("on", True), ("go", False)]))
            self.assertEqual(v.header(order["shader"])["IMPORTED"]["card"]["PATH"], order["files"][0])
            self.assertEqual(len(base64.b64decode(order["images"][0][1])), 64 * 32 * 4)
            json.dumps(order)
            for path in ("../card.png", "none.png", "/etc/passwd"):
                with self.assertRaises(v.Skip):
                    v.job(text.replace("./card.png", path), None, folder)

    def test_what_cannot_be_compared_is_named(self):
        image = '{"NAME":"%s","TYPE":"image"}'
        for inputs, body, why in ((image % "startImage" + "," + image % "endImage", "", "a transition"), (image % "other", "", "more pictures"),
                                  ('{"NAME":"a","TYPE":"audio"}', "", "sound"), ('{"NAME":"a","TYPE":"float"}', "", "a has no DEFAULT"),
                                  ("", "DATE.x", "the date")):
            with self.assertRaisesRegex(v.Skip, why):
                v.job('/*{"INPUTS":[%s]}*/ %s' % (inputs, body), None, "")
        for text in ("void main() {}", "/* words */", "/*[1]*/"):
            with self.assertRaises(v.Skip):
                v.header(text)

    def test_only_passes_buffers_and_pictures_are_the_subject(self):
        for said, good in (({}, False), ({"PASSES": [{}]}, False), ({"PASSES": [{}, {}]}, True), ({"PASSES": [{"TARGET": "a"}]}, True),
                           ({"IMPORTED": {"a": {"PATH": "b.png"}}}, True)):
            self.assertEqual(v.subject(said), good)


if __name__ == "__main__":
    unittest.main()
