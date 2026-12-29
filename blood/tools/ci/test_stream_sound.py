"""python3 -P tools/ci/test_stream_sound.py, from blood/. The filter that keeps a reader's sound at its pictures is written in one place."""
import os
import re
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
HOME = "pkgs/live_source/stream_sound.blood"
# A file that is played faster or slower: its clock is stretched between two filters, and no packet of a file is lost.
OTHER_SPEED = ("pkgs/live_source/args.blood", "aresample=50000:async=1:first_pts=0,asetrate=")


def writers():
    """(file, line) of every filter that follows the times of its sound, outside of tests."""
    for top in ("pkgs", "apps"):
        for folder, _, names in os.walk(os.path.join(ROOT, top)):
            for name in names:
                if not name.endswith(".blood") or name.endswith("_tests.blood"):
                    continue
                path = os.path.join(folder, name)
                with open(path, encoding="utf-8") as f:
                    for line in f:
                        if re.search(r"aresample=[^\"]*async=", line):
                            yield os.path.relpath(path, ROOT).replace(os.sep, "/"), line.strip()


class StreamSound(unittest.TestCase):
    def test_every_reader_takes_the_shared_filter(self):
        own = [(path, line) for path, line in writers() if path != HOME and not (path == OTHER_SPEED[0] and OTHER_SPEED[1] in line)]
        self.assertEqual(own, [], "use freemix.live_source.stream_sound: without its limit FFmpeg leaves the sound up to 100 ms from its pictures")

    def test_the_shared_filter_closes_the_gap_of_one_lost_packet(self):
        with open(os.path.join(ROOT, HOME), encoding="utf-8") as f:
            text = f.read()
        self.assertEqual(re.findall(r"pub fn stream_sound.*min_hard_comp=([0-9.]+)", text), ["0.02"])


if __name__ == "__main__":
    unittest.main()
