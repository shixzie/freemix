"""python3 -P tools/ci/test_ci.py, from blood/. Needs no machine."""
import datetime
import importlib.machinery
import importlib.util
import os
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import onhost  # noqa: E402
import plan  # noqa: E402

loader = importlib.machinery.SourceFileLoader("fmci", os.path.join(HERE, "fmci"))
fmci = importlib.util.module_from_spec(importlib.util.spec_from_loader("fmci", loader))
loader.exec_module(fmci)
TREE = os.path.dirname(os.path.dirname(HERE))


def done(code, **more):
    return dict(state="done", code=code, **more)


class Selection(unittest.TestCase):
    def names(self, *files):
        steps, why = plan.change(TREE, list(files), plan.pipeline("change"))
        return [s["name"] for s in steps], why

    def test_a_low_package_reaches_the_daemon_and_its_smoke_scripts(self):
        names, why = self.names("pkgs/types/types.blood")
        self.assertEqual(names.count("freemixd, mem_daemon.sh"), 1)
        self.assertNotIn("build freemixd", names)
        self.assertGreater(why["members"], 60)

    def test_a_document_runs_no_package_test(self):
        self.assertEqual(self.names("README.md")[0], ["check", "quality"])

    def test_the_lock_file_and_ci_itself_select_everything(self):
        for file in ("package.lock", "tools/ci/plan.py"):
            why = self.names(file)[1]
            self.assertEqual(why["members"], why["of"])

    def test_dependents_and_links_go_opposite_ways(self):
        found = {"a": ("pkgs/a", set()), "b": ("pkgs/b", {"a"}), "c": ("pkgs/c", {"b"}), "d": ("pkgs/d", set())}
        self.assertEqual(plan.dependents(found, {"a"}), {"a", "b", "c"})
        self.assertEqual(plan.links(found, "c"), {"a", "b", "c"})


class Verdicts(unittest.TestCase):
    step = dict(name="x.sh", kind="script", limit=300)

    def judge(self, *attempts, held={}, skips=()):
        return plan.judge(self.step, list(attempts), held, skips)[0]

    def test_words(self):
        self.assertEqual(self.judge(done(0)), "pass")
        self.assertEqual(self.judge(done(1), done(0)), "flaky")
        self.assertEqual(self.judge(done(1), done(1)), "fail")
        self.assertEqual(self.judge(), "infra")
        self.assertEqual(self.judge(dict(state="infra", code=125)), "infra")
        self.assertEqual(self.judge(dict(state="timeout", code=-1)), "timeout")
        self.assertEqual(self.judge(done(1), held={"x.sh": dict(owner="a", until="b")}), "quarantined")

    def test_a_skip_nobody_expected_fails(self):
        self.assertEqual(self.judge(done(77, needs="vulkan")), "fail")
        self.assertEqual(self.judge(done(77, needs="vulkan"), skips=["x.sh"]), "skipped")
        self.assertEqual(self.judge(done(77), skips=["x.sh"]), "fail")

    def test_only_findings_that_the_base_has_are_excused(self):
        text = "x\nNEW findings:\n  lint silent_catch  pkgs/a/b.blood:%d  f: y\n%sFAIL: 1 new\n"
        mine, theirs = onhost.findings(text % (7, "")), onhost.findings(text % (9, "  lint other  z:1\n"))
        self.assertTrue(mine and mine < theirs)
        self.assertEqual(self.judge(done(1, new=[], inherited=16)), "inherited")
        self.assertEqual(self.judge(done(1, new=["x"], inherited=16)), "fail")
        self.assertEqual(self.judge(done(1, new=[], inherited=0)), "fail")

    def test_nothing_run_is_never_green(self):
        self.assertEqual(plan.overall([]), 4)
        self.assertEqual(plan.overall(["pass", "infra"]), 4)
        self.assertEqual(plan.overall(["pass", "blocked", "fail"]), 1)
        self.assertEqual(plan.overall(["pass", "flaky", "quarantined", "skipped"]), 0)

    def test_quarantine_ends(self):
        def held(line):
            with tempfile.NamedTemporaryFile("w", suffix=".tsv") as file:
                file.write(line + "\n")
                file.flush()
                return plan.quarantine(datetime.date(2026, 12, 24), file.name)
        self.assertIn("a.sh", held("a.sh\tme\t2026-12-20\t2026-12-30\twhy"))
        for line in ("a.sh\tme\t2026-12-01\t2026-12-10\twhy", "a.sh\tme\t2026-12-20\t2027-02-01\twhy", "a.sh\t\t2026-12-20\t2026-12-30\twhy"):
            with self.assertRaises(plan.Wrong):
                held(line)


class Order(unittest.TestCase):
    def ran(self, steps, fails=()):
        """The order of starts and ends, without containers."""
        with tempfile.TemporaryDirectory() as folder:
            with open(folder + "/run.json", "w") as file:
                fmci.json.dump(dict(slot="s", once=False, members=[]), file)
            run, seen = onhost.Run(folder), []

            def step(s):
                seen.append("+" + s["name"])
                onhost.time.sleep(0.03)
                seen.append("-" + s["name"])
                return dict(state="done", code=int(s["name"] in fails))
            run.step = step
            run.schedule([dict(dict(kind="script"), **s) for s in steps])
            with open(folder + "/results.jsonl", "a+") as file:
                file.seek(0)
                return seen, [fmci.json.loads(l)["step"] for l in file]

    def test_steps_wait_for_each_other_for_memory_and_for_the_database(self):
        small = dict(weight=1)
        self.assertEqual(self.ran([dict(name="a", db="1", **small), dict(name="b", db="1", **small)])[0], ["+a", "-a", "+b", "-b"])
        self.assertEqual(self.ran([dict(name="a", db="1", **small), dict(name="b", db="2", **small)])[0][:2], ["+a", "+b"])
        self.assertEqual(self.ran([dict(name="a", db="1"), dict(name="b", db="2")])[0], ["+a", "-a", "+b", "-b"])   # No weight: alone.
        self.assertEqual(self.ran([dict(name="b", db="2", after=["a"], **small), dict(name="a", db="1", **small)])[0], ["+a", "-a", "+b", "-b"])

    def test_a_plan_that_waits_for_itself_ends(self):
        self.assertEqual(self.ran([dict(name="a", after=["b"]), dict(name="b", after=["b"]), dict(name="c")]), (["+c", "-c"], ["a", "b"]))
        steps, _ = plan.change(TREE, ["pkgs/types/types.blood"], plan.pipeline("change"))
        for step in steps:
            step.update(weight=1, db=step["name"])
        self.assertEqual(self.ran(steps)[1], [])

    def test_what_a_failure_blocks_is_noted(self):
        self.assertEqual(self.ran([dict(name="a", stop=True), dict(name="b")], fails=["a"]), (["+a", "-a"], ["b"]))
        steps = [dict(name="a", program="p"), dict(name="b", needs_programs=["p"], after=["a"]), dict(name="c")]
        self.assertEqual(self.ran(steps, fails=["a"]), (["+a", "-a", "+c", "-c"], ["b"]))


class Reading(unittest.TestCase):
    text = ("query-v2 test scope=local\nfreemix.a.one: with (words) (depth 0, Direct) vm\n  pass cases=1\n"
            "freemix.a.two (depth 1, Tape) native\n  fail cases=1: blood failure: assert failed\n\n  rerun: blood test\n"
            "listed=0 picked=2 executed=2 passed=1 failed=1 skipped=0 refused=0\n")

    def test_failed_tests_are_named(self):
        self.assertEqual(onhost.failed_tests(self.text), ["freemix.a.two"])
        self.assertEqual(onhost.SUMMARY.findall(self.text)[-1][4], "1")

    def test_the_same_files_make_the_same_tree(self):
        with tempfile.TemporaryDirectory() as one, tempfile.TemporaryDirectory() as two:
            for n, root in enumerate((one, two)):
                os.makedirs(root + "/blood/.blood")
                for name in ("workspace.blood", "b", "a", ".blood/cache%d" % n):
                    with open("%s/blood/%s" % (root, name), "w") as file:
                        file.write(name)
                os.utime(root + "/blood/a", (n, n))
            self.assertEqual(fmci.pack(one), fmci.pack(two))
            with open(two + "/blood/a", "a") as file:
                file.write("x")
            self.assertNotEqual(fmci.pack(one)[1], fmci.pack(two)[1])

    def test_green_is_said_only_of_a_whole_run_of_these_files(self):
        with tempfile.TemporaryDirectory() as runs, tempfile.TemporaryDirectory() as src:
            os.makedirs(src + "/blood")
            open(src + "/blood/workspace.blood", "w").close()
            fmci.RUNS, tree = runs, fmci.pack(src)[1]
            self.assertIsNone(fmci.green(None, src)[0]["green"])
            for n, (kind, exit_code, want) in enumerate((("slot", 0, None), ("change", None, None), ("change", 1, False), ("change", 4, None), ("change", 0, True))):
                os.makedirs("%s/1224T00000%d-aaaa" % (runs, n))
                fmci.keep("%s/1224T00000%d-aaaa" % (runs, n), "report.json", fmci.json.dumps(dict(
                    run="1224T00000%d-aaaa" % n, kind=kind, tree=tree, exit=exit_code, steps=[dict(name="x", verdict="fail" if exit_code == 1 else "pass", reason="")])))
                self.assertIs(fmci.green(None, src)[0]["green"], want)
            open(src + "/blood/another", "w").close()
            self.assertIsNone(fmci.green(None, src)[0]["green"])

    def test_verbs_refuse_what_is_no_argument(self):
        self.assertEqual(fmci.verb("s", "test", ["pkgs/a", "x;;y"])["filters"], ["x", "y"])
        for call in (("s", "test", ["a;b"]), ("s", "script", ["/etc/x.sh"]), ("s", "script", ["tools/../x.sh"]), ("S;", "check", []), ("s", "build", ["a b", "c"])):
            with self.assertRaises(plan.Wrong):
                fmci.verb(*call)


if __name__ == "__main__":
    unittest.main()
