"""Exercise the judge of isf_reference.py on painted pictures, without a renderer."""
import base64
import contextlib
import hashlib
import io
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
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
            still = leaf in ("chain.fs", "card.fs", "controls.fs")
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
        self.assertEqual(v.judge_set("a.fs", good, moved(good, 20, 90))[:2], ("same", False))
        kind, wrong, words = v.judge_set("a.fs", good, moved(good, 21, 90))
        self.assertEqual((kind, wrong), ("different", True))
        self.assertIn("99.0% of the places agree", words)

    def test_a_known_difference_excuses_no_larger_one(self):
        good = ALL["walk.fs"][2]
        with put(KNOWN_DIFFERENT={"a.fs": (0.9, "noise")}):
            self.assertEqual(v.judge_set("a.fs", good, moved(good, 200, 90))[:2], ("different", False))
            self.assertEqual(v.judge_set("a.fs", good, moved(good, 210, 90))[:2], ("different", True))
            self.assertIn("still names it", v.judge_set("a.fs", good, good)[2])

    def test_one_single_colour_is_counted_apart(self):
        self.assertEqual(v.judge_set("a.fs", bytes(8192), bytes(8192))[:2], ("flat", False))


@contextlib.contextmanager
def put(**names):
    """Other values in isf_reference for a while."""
    before = {name: getattr(v, name) for name in names}
    for name, value in names.items():
        setattr(v, name, value)
    try:
        yield
    finally:
        for name, value in before.items():
            setattr(v, name, value)


class Page:
    """Stands in for the page: `answer` gets the file and the pictures that it should show."""
    def __init__(self, answer, truth):
        self.answer, self.truth = answer, truth

    def draw(self, order):
        leaf = next(name for name in self.truth if f"/{name}/" in order["shader"] or v.OWN.get(name, ("",))[0][-60:] == order["shader"][-60:])
        return self.answer(leaf, self.truth[leaf])


def right(leaf, pictures):
    return {"pictures": [base64.b64encode(b"".join(p[y * 256:(y + 1) * 256] for y in reversed(range(32)))).decode() for p in pictures]}


class Own(unittest.TestCase):
    def run_own(self, answer, ours=None):
        def look(probe, host, folder, leaf, role, n, images):
            return (ours or ALL)[leaf][v.PICTURES.index(n)], ""
        faults = []
        with tempfile.TemporaryDirectory() as folder, put(look=look), contextlib.redirect_stdout(io.StringIO()):
            v.own(Page(answer, ALL), "", "", folder, faults)
        return faults

    def test_right_pictures_have_no_fault(self):
        self.assertEqual(self.run_own(right), [])

    def test_no_or_too_few_pictures_are_a_fault_of_every_file(self):
        for answer in (lambda leaf, p: {"pictures": []}, lambda leaf, p: {}, lambda leaf, p: right(leaf, p[:1])):
            faults = self.run_own(answer)
            self.assertEqual(len(faults), len(v.OWN))
            self.assertIn("3 were asked for", faults[0])

    def test_a_short_picture_is_a_fault(self):
        self.assertIn("4 bytes for a picture", self.run_own(lambda leaf, p: {"pictures": ["AAAAAA=="] * 3})[0])

    def test_webgl_that_goes_away_hides_nothing(self):
        def answer(leaf, pictures):
            return right(leaf, [bytes(8192)] * 3) if leaf == "chain.fs" else {"lacks": "no WebGL"} if leaf == "order.fs" else right(leaf, pictures)
        faults = self.run_own(answer)
        self.assertEqual([f.split(",")[0].split(":")[0] for f in faults], ["chain.fs"] * 3 + ["order.fs"])

    def test_wrong_controls_are_seen(self):
        ours = dict(ALL)
        ours["controls.fs"] = [moved(p, 16, 10) for p in ALL["controls.fs"]]
        faults = self.run_own(right, ours)
        self.assertEqual(len(faults), 3)
        self.assertIn("controls.fs, picture 1: 16 of 2048 places differ, right is the other one", faults[0])


class Published(unittest.TestCase):
    """Ten files. What FreeMix draws is always the walking picture, if it draws."""
    TRUTH = {f"{n}.fs": [ALL["walk.fs"][2]] for n in range(10)}

    def run_set(self, answer=right, refused=(), ours=None, **names):
        def look(probe, host, folder, leaf, role, n, images):
            return (None, "no") if leaf in refused else (ours or self.TRUTH[leaf][0], "")
        faults, questions, said = [], [], io.StringIO()
        with tempfile.TemporaryDirectory() as source, tempfile.TemporaryDirectory() as work:
            for leaf in self.TRUTH:
                with open(os.path.join(source, leaf), "w") as out:
                    out.write('/*{"PASSES":[{"TARGET":"a"},{}]}*/ /*/%s/*/' % leaf)
            with put(look=look, **{"SET_DIGEST": "known", **names}), contextlib.redirect_stdout(said):
                v.published(Page(answer, self.TRUTH), "", "", work, source, faults, questions)
                code = v.verdict(True, faults, questions)
        return code, faults, questions, said.getvalue()

    def test_a_set_that_agrees_waits_for_its_number_and_then_passes(self):
        self.assertEqual(self.run_set()[0], 75)
        self.assertEqual(self.run_set(SET_SAME=10)[0], 0)
        self.assertEqual(self.run_set(SET_SAME=10, SET_DIGEST=None)[0], 75)
        self.assertEqual(self.run_set(SET_SAME=11)[:2], (1, ["10 published files are the same in both, and it must be 11"]))

    def test_nine_files_that_are_not_drawn_are_missed(self):
        def answer(leaf, pictures):
            return right(leaf, pictures) if leaf == "0.fs" else {"refused": "no"}
        code, faults, _, said = self.run_set(answer, SET_SAME=10)
        self.assertEqual((code, faults), (1, ["1 published files are the same in both, and it must be 10"]))
        self.assertIn("9 not compared", said)

    def test_blank_pictures_do_not_count(self):
        code, faults, _, said = self.run_set(lambda leaf, p: right(leaf, [bytes(8192)]), ours=bytes(8192), SET_SAME=1)
        self.assertEqual((code, faults), (1, ["no published file was the same in both"]))
        self.assertIn("10 of one single colour", said)

    def test_a_file_that_only_freemix_refuses_needs_its_reason(self):
        code, _, questions, _ = self.run_set(refused=("3.fs",), SET_SAME=9)
        self.assertEqual((code, questions), (1, ["3.fs: FreeMix does not draw it: no"]))
        self.assertEqual(self.run_set(refused=("3.fs",), SET_SAME=9, KNOWN_REFUSED={"3.fs": "too large"})[0], 0)
        both = self.run_set(lambda leaf, p: {"refused": "no"} if leaf == "3.fs" else right(leaf, p), refused=("3.fs",), SET_SAME=9)
        self.assertEqual(both[0], 0)

    def test_a_broken_comparison_is_no_open_question(self):
        code, faults, _, _ = self.run_set(lambda leaf, p: {"pictures": []} if leaf == "3.fs" else right(leaf, p))
        self.assertEqual((code, len(faults)), (1, 1))
        with contextlib.redirect_stdout(io.StringIO()):
            self.assertEqual(v.verdict(True, ["Chromium closed the connection"], []), 1)
            self.assertEqual(v.verdict(True, [], ["a.fs: differs"]), 75)
            self.assertEqual(v.verdict(False, [], []), 0)


class Wall(unittest.TestCase):
    def test_only_filters_of_its_own_are_a_wall(self):
        browser, page, gpu = "chromium --user-data-dir=/p", "chromium --type=renderer --user-data-dir=/p", "chromium --type=gpu-process"
        with put(filters={1: 1, 2: 1, 3: 2, 4: 2}.get):
            self.assertEqual(v.wall([(1, browser), (3, gpu), (4, page)]), "")
            self.assertIn("draws is not in it", v.wall([(1, browser), (2, gpu), (4, page)]))
            self.assertIn("draws is not in it", v.wall([(1, browser), (3, gpu), (2, gpu), (4, page)]))
            self.assertIn("runs the page is not in it", v.wall([(1, browser), (3, gpu), (2, page)]))
            self.assertIn("no process that draws", v.wall([(1, browser), (4, page)]))
            self.assertIn("browser itself was not found", v.wall([(1, "chromium"), (3, gpu), (4, page)]))
        # Two that a snap leaves outside: what was started has no filter, the browser and the one that draws have the snap's.
        with put(filters={1: 0, 2: 2, 3: 3, 4: 2}.get):
            started = "snap run --shell chromium --user-data-dir=/p"
            self.assertIn("draws is not in it", v.wall([(1, started), (2, browser), (3, page), (4, gpu)]))
        self.assertGreaterEqual(v.filters(os.getpid()), 0)

    def test_a_process_that_ends_meanwhile_is_no_verdict(self):
        gone = subprocess.Popen(["true"])
        gone.wait()
        lists = [[(gone.pid, "chromium --user-data-dir=/p")], []]
        self.assertEqual(v.wall_now(lambda: lists.pop(0)), "the browser itself was not found")
        with put(time=type("Now", (), {"sleep": staticmethod(lambda s: None)})):
            self.assertIn("end as fast", v.wall_now(lambda: [(gone.pid, "chromium --user-data-dir=/p")]))

    def test_chromium_starts_with_its_sandbox_and_ends_with_the_script(self):
        # A stand-in for Chromium that never answers, and a signal as `timeout` sends it.
        with tempfile.TemporaryDirectory() as folder:
            def file(name, text):
                with open(os.path.join(folder, name), "w") as out:
                    out.write(text)
                return os.path.join(folder, name)
            noted, build = os.path.join(folder, "noted"), file("build.js", "x")
            os.chmod(file("chromium", f'#!/bin/sh\necho "$@" >{noted}.words\nsleep 50 &\necho $! >{noted}.part\nmv {noted}.part {noted}\nwait\n'), 0o700)
            lock = file("lock", "version 1\nbuild-sha256 " + hashlib.sha256(b"x").hexdigest())
            code = (f"import sys; sys.path.insert(0, {os.path.dirname(os.path.abspath(v.__file__))!r}); import isf_reference as v; "
                    f"v.LOCK = {lock!r}; sys.argv = ['x', 'own', '-', '-', {build!r}]; v.main()")
            env = dict(os.environ, FM_WORK=folder, FM_BIN=folder, PATH=folder + ":" + os.environ["PATH"])
            script = subprocess.Popen([sys.executable, "-B", "-c", code], env=env)
            try:
                end = time.monotonic() + 20
                while not os.path.exists(noted) and time.monotonic() < end:
                    time.sleep(0.05)
                with open(noted) as text, open(noted + ".words") as words:
                    pid, said = int(text.read()), words.read()
                self.assertNotIn("--no-sandbox", said)
                self.assertIn("--proxy-bypass-list=<-loopback>", said)
                script.send_signal(signal.SIGTERM)
                self.assertEqual(script.wait(20), 128 + signal.SIGTERM)
                time.sleep(0.2)
                with self.assertRaises(ProcessLookupError):
                    os.kill(pid, 0)
            finally:
                script.kill()
                script.wait()
                with contextlib.suppress(OSError, ValueError), open(noted) as text:
                    os.kill(int(text.read()), signal.SIGKILL)

    def test_the_digest_of_a_set_sees_names_and_bytes_and_follows_no_link(self):
        with tempfile.TemporaryDirectory() as folder:
            def add(name, text):
                with open(os.path.join(folder, name), "w") as out:
                    out.write(text)
                return v.digest(folder)
            seen = [add("a.fs", "1"), add("b.fs", "2"), add("b.fs", "3")]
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
