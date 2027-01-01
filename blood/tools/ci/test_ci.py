"""python3 -P tools/ci/test_ci.py, from blood/. Needs no machine."""
import datetime
import fcntl
import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import tempfile
import threading
import time
import unittest
from unittest import mock

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import onhost  # noqa: E402
import plan  # noqa: E402

loader = importlib.machinery.SourceFileLoader("fmci", os.path.join(HERE, "fmci"))
fmci = importlib.util.module_from_spec(importlib.util.spec_from_loader("fmci", loader))
loader.exec_module(fmci)
TREE = os.path.dirname(os.path.dirname(HERE))
sys.path += [os.path.join(TREE, "tools/e2e"), os.path.join(HERE, "image")]
import needs  # noqa: E402
import outside  # noqa: E402
import run_all  # noqa: E402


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

    def test_a_document_of_ci_does_not_select_everything(self):
        self.assertEqual(self.names("tools/ci/README.md")[0], ["check", "quality"])

    def test_what_is_built_for_a_release_is_asked_for_its_glibc(self):
        steps = {s["name"]: s for s in plan.change(TREE, ["pkgs/types/types.blood"], plan.pipeline("change"))[0]}
        order, asked = list(steps), steps["glibc_promise.sh"]
        self.assertLessEqual({"freemixd", "freemix-cli"}, set(asked["needs_programs"]))
        for program in asked["needs_programs"]:
            build = "freemixd, mem_daemon.sh" if program == "freemixd" else "build " + program
            self.assertIn(build, asked["after"])
            self.assertLess(order.index(build), order.index("glibc_promise.sh"))
        self.assertLess(order.index("glibc_promise.sh"), order.index("daemon_smoke.sh"))
        with open(os.path.join(TREE, "tools/package/programs.tsv"), encoding="utf-8") as file:
            released = {line.split("\t")[0] for line in file if line.split("\t")[2:3] == ["yes"]}
        self.assertLessEqual(set(asked["needs_programs"]), released)

    def test_the_glibc_script_runs_once_when_it_changes(self):
        names = self.names("tools/e2e/glibc_promise.sh")[0]
        self.assertEqual([n for n in names if n in ("build freemix-cli", "glibc_promise.sh")], ["build freemix-cli", "glibc_promise.sh"])

    def test_heavy_steps_get_a_large_machine(self):
        self.assertEqual(plan.size(plan.change(TREE, [], plan.pipeline("change"))[0]), "large")
        for call, want in ((("test", ["apps/freemix-cli"]), "large"), (("test", ["-"]), "large"), (("test", ["pkgs/clock"]), "default"), (("script", ["tools/e2e/quality.sh"]), "large"),
                           (("build", ["freemixd_main.main", "freemixd"]), "large"), (("check", ["-"]), "default")):
            self.assertEqual(plan.size([fmci.verb("s", *call)]), want, call)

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
    def ran(self, steps, fails=(), together=()):
        """The order of starts and ends, without containers. A step named in `together` ends only when all of them have started, or after five
        seconds: a busy computer must not make two steps that do run together look like one after the other."""
        with tempfile.TemporaryDirectory() as folder:
            with open(folder + "/run.json", "w") as file:
                fmci.json.dump(dict(slot="s", once=False, members=[]), file)
            run, seen = onhost.Run(folder), []
            started = {name: threading.Event() for name in together}

            def step(s):
                seen.append("+" + s["name"])
                if s["name"] in started:
                    started[s["name"]].set()
                    for other in started.values():
                        other.wait(5)
                else:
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
        self.assertEqual(sorted(self.ran([dict(name="a", db="1", **small), dict(name="b", db="2", **small)], together=("a", "b"))[0][:2]), ["+a", "+b"])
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


class Again(unittest.TestCase):
    """A machine that an earlier run has used."""

    def left(self, slot):
        """What is in the slot's bin/ after the beginning of SETUP. No tree has arrived, so it ends there, with 90."""
        with tempfile.TemporaryDirectory() as top:
            os.makedirs(os.path.join(top, slot, "bin"))
            with open(os.path.join(top, slot, "bin", "freemix-cli"), "w") as file:
                file.write("built from another change")
            text = onhost.SETUP.replace("/root/ws", top).replace("/run-dir", top)
            ended = subprocess.run(["sh", "-c", text], env=dict(os.environ, S=slot, TREE="none"), capture_output=True, text=True)
            self.assertEqual(ended.returncode, 90, ended.stderr)
            return os.listdir(os.path.join(top, slot, "bin"))

    def test_a_change_finds_no_program_of_an_earlier_one(self):
        self.assertEqual(self.left("change"), [])
        self.assertEqual(self.left("mine"), ["freemix-cli"])


class Outside(unittest.TestCase):
    """A change from outside is data. Nothing in it may run on the computer that holds the key."""

    def setUp(self):
        self.top = os.path.realpath(tempfile.mkdtemp())
        self.addCleanup(shutil.rmtree, self.top)
        self.src, self.marker = os.path.join(self.top, "change"), os.path.join(self.top, "marker")
        for folder, _, files in os.walk(TREE):
            for name in files:
                part = os.path.relpath(os.path.join(folder, name), TREE)
                if name == "package.blood" or part in ("workspace.blood", "tools/package/programs.tsv", "tools/e2e/MANIFEST.tsv"):
                    with open(os.path.join(TREE, part), encoding="utf-8") as file:
                        self.write("blood/" + part, file.read())
        self.git("init", "-q")
        self.commit()
        self.base = self.git("rev-parse", "HEAD").strip()

    def write(self, name, text):
        path = os.path.join(self.src, name)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as file:
            file.write(text)

    def git(self, *args):
        return subprocess.run(["git", "--git-dir=" + self.src + "/.git", "--work-tree=" + self.src, "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
                              check=True, capture_output=True, text=True, cwd=self.src).stdout

    def commit(self):
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "x")

    def repository_in(self, folder):
        """A folder of the change that git takes for a repository, whose config names a program."""
        self.write("../bait", "#!/bin/sh\necho ran >>'%s'\n" % self.marker)
        os.chmod(os.path.join(self.top, "bait"), 0o755)
        self.write(folder + "/HEAD", "ref: refs/heads/x\n")
        self.write(folder + "/objects/x", "")
        self.write(folder + "/refs/x", "")
        self.write(folder + "/config", "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = .\n\tfsmonitor = %s/bait\n[diff]\n\texternal = %s/bait\n" % (self.top, self.top))
        self.commit()

    def call(self, *args):
        out, err, sys.stdout, sys.stderr = sys.stdout, sys.stderr, open(os.devnull, "w"), open(os.devnull, "w")
        try:
            return fmci.main([*args, "--src", self.src, "--base", self.base])
        finally:
            sys.stdout.close()
            sys.stderr.close()
            sys.stdout, sys.stderr = out, err

    def test_a_repository_inside_the_change_is_never_obeyed(self):
        self.repository_in("blood")
        # The bait works: git that looks for a repository from this folder runs the program.
        subprocess.run(["git", "-c", "safe.bareRepository=all", "-C", self.src + "/blood", "ls-files", "--others"], capture_output=True)
        self.assertTrue(os.path.exists(self.marker), "the bait does not work with this git, so this test shows nothing")
        os.remove(self.marker)
        with self.subTest("the functions"):
            try:
                files = fmci.changed_files(self.src, self.base)
                fmci.before(self.src, self.base, None, files + ["workspace.blood"])
            except plan.Wrong:
                files = None
            self.assertFalse(os.path.exists(self.marker), "a program of the change ran")
            self.assertEqual(files, ["HEAD", "config", "objects/x", "refs/x"])
        with self.subTest("the whole way to the plan"):
            self.assertEqual(self.call("plan"), 0)
            self.assertFalse(os.path.exists(self.marker), "a program of the change ran")
        with self.subTest("from outside"):
            for command in ("plan", "change"):
                with self.assertRaisesRegex(plan.Wrong, "looks like a git repository"):
                    self.call(command, "--untrusted")
            self.assertFalse(os.path.exists(self.marker), "a program of the change ran")

    def test_what_looks_like_a_repository_is_refused_from_outside(self):
        self.assertEqual(self.call("plan", "--untrusted"), 0)
        for names in (("HEAD", "objects/x", "refs/x"), ("head", "Objects/x", "REFS/x"), ("HEAD", "commondir"), (".git",), (".GIT/x",)):
            for name in names:
                self.write("blood/pkgs/deep/er/" + name, "x")
            with self.assertRaisesRegex(plan.Wrong, "looks like a git repository"):
                fmci.refuse_repositories(self.src)
            shutil.rmtree(self.src + "/blood/pkgs/deep")
        fmci.refuse_repositories(self.src)
        os.rename(self.src + "/.git", self.top + "/away")
        with self.assertRaisesRegex(plan.Wrong, "not a folder"):
            fmci.refuse_repositories(self.src)

    def test_a_worktree_is_still_read(self):
        self.write("blood/new.txt", "x")
        self.git("worktree", "add", "-q", self.top + "/second", "HEAD")
        with open(self.top + "/second/blood/other.txt", "w", encoding="utf-8") as file:
            file.write("x")
        self.assertEqual(fmci.changed_files(self.src, "HEAD"), ["new.txt"])
        self.assertEqual(fmci.changed_files(self.top + "/second", "HEAD"), ["other.txt"])

    def test_links_stay_links_and_lead_nowhere(self):
        secret = os.path.join(self.top, "secret")
        os.makedirs(secret)
        for name in ("key", "package.blood"):
            with open(os.path.join(secret, name), "w", encoding="utf-8") as file:
                file.write('Package { name: "the secret" }')
        os.symlink(secret + "/key", self.src + "/blood/one")
        os.symlink(secret, self.src + "/blood/folder")
        data = fmci.gzip.decompress(fmci.pack(self.src)[0])
        self.assertNotIn(b"the secret", data)
        with tarfile.open(fileobj=fmci.io.BytesIO(data)) as tar:
            self.assertTrue(tar.getmember("blood/one").issym())
            self.assertFalse([n for n in tar.getnames() if n.startswith("blood/folder/")])
        os.symlink(secret, self.src + "/blood/pkgs/linked")
        with self.assertRaisesRegex(plan.Wrong, "leads out of the tree"):
            self.call("plan")
        os.remove(self.src + "/blood/pkgs/linked")
        os.remove(self.src + "/blood/tools/e2e/MANIFEST.tsv")
        os.symlink(secret + "/key", self.src + "/blood/tools/e2e/MANIFEST.tsv")
        with self.assertRaisesRegex(plan.Wrong, "leads out of the tree"):
            self.call("plan")
        os.rename(self.src + "/blood", self.top + "/real")
        os.symlink(self.top + "/real", self.src + "/blood")
        with self.assertRaisesRegex(plan.Wrong, "is a link"):
            fmci.refuse_repositories(self.src)

    def test_here_is_refused_with_the_pool_or_a_given_machine(self):
        with self.assertRaisesRegex(plan.Wrong, "--here"):
            fmci.main(["change", "--here", "--pool", "12", "--src", self.src, "--base", self.base])

    def test_the_log_holds_no_command_for_the_runner(self):
        for text in ("::set-env name=A::b", "x\r::add-mask::y", "  ::error::z", "##[error]q", "\x1b[31m"):
            said = fmci.tame(text)
            self.assertNotIn("::", said)
            self.assertNotIn("##[", said)
            self.assertNotRegex(said, r"[\r\x1b]")


class Machines(unittest.TestCase):
    def test_a_machine_that_was_given_is_used_and_never_stopped(self):
        asked, old = [], (fmci.boat, fmci.GIVEN)
        answers = {"cat ~/fm/image": "freemix-ci:7\n"}

        def boat(*args, **_):
            asked.append(args[0])
            return dict(stdout=answers.get(args[-1], "READY\n"))

        fmci.boat, fmci.GIVEN = boat, "bx_given"
        try:
            self.assertEqual(fmci.lease("large", 7, "s"), ("bx_given", False))
            fmci.release("bx_given")
            with self.assertRaises(fmci.Infra):   # Another image would judge with other tools.
                fmci.lease("large", 8, "s")
            with self.assertRaises(plan.Wrong):
                fmci.lease("large", 7, "s", untrusted=True)
            answers[fmci.PREPARE] = "NODOCKER\n"
            with self.assertRaises(fmci.Infra):
                fmci.lease("large", 7, "s")
        finally:
            fmci.boat, fmci.GIVEN = old
        self.assertEqual(set(asked), {"exec"})

    def test_machines_that_have_stopped_count_as_starts(self):
        old, day = fmci.boat, fmci.time.strftime("%Y-%m-%d", fmci.time.gmtime())
        stopped = [dict(id="bx_%d" % n, name="n", state="stopped", createdAt=day + "T00:00:00Z") for n in range(3)]
        plenty = dict(planIncluded=dict(vmHoursRemaining=200, vmHours=555, periodEnd=day), starts=dict(day=dict(remaining=99)))
        fmci.boat = lambda *args, **_: plenty if args[0] == "limits" else dict(sandboxes=stopped if "--all" in args else [])
        try:
            self.assertGreaterEqual(fmci.budget()["own_starts"], 3)
            self.assertEqual(fmci.budget()["machines"], [])
        finally:
            fmci.boat = old


class Interrupted(unittest.TestCase):
    def setUp(self):
        share = self.enterContext(tempfile.TemporaryDirectory())
        for name, text in (("pool", "12 work\n"), ("key", "k"), ("boat-12.id", "bx_1"), ("boat-12.8792", "https://fake-8792.on.boat.dev")):
            with open(os.path.join(share, name), "w") as file:
                file.write(text)
        with mock.patch.object(fmci.pool, "SHARE", share):
            server = self.server = fmci.pool.Server("12", mock.Mock())
        server.turn = lambda: None
        server.log = mock.Mock(return_value=b"stale log")
        with mock.patch.object(fmci.pool, "zstd", bytes):
            self.run_ = fmci.pool.Run(share, dict(slot="s", once=False, members=[]), server, b"", None, "1", lambda line: None)
        self.step = dict(kind="check", name="check", argv=["blood", "check"], limit=100, again=True)

    def test_a_judgement_that_is_stopped_stops_its_job(self):
        asked, server = [], self.server

        def ask(path, data=None, headers=None, timeout=30):
            asked.append(path.partition("&")[0])
            if path.startswith("/job/"):
                raise KeyboardInterrupt
            return dict(job="abc")

        server.ask = ask
        with self.assertRaises(KeyboardInterrupt):
            server.job(b"", "", slot="s")
        self.assertEqual(asked, ["/run?slot=s", "/job/abc", "/stop?job=abc"])

    def test_main_interrupt_stops_polling_jobs_and_a_racing_upload(self):
        # A shell starts a job with `&` with SIGINT ignored, and Python then sets no handler of its own.
        self.addCleanup(signal.signal, signal.SIGINT, signal.signal(signal.SIGINT, signal.default_int_handler))
        ready = threading.Barrier(4, timeout=60)   # to end a test that hangs; it judges nothing
        stopped, calls, lock = threading.Event(), [], threading.Lock()

        class Turn(threading.Condition):
            def wait(self, timeout=None):
                # The scheduler has launched all workers and is about to sleep.
                ready.wait()
                signal.raise_signal(signal.SIGINT)

        def ask(path, *args):
            with lock:
                calls.append(path)
                name = str(sum(p.startswith("/run?") for p in calls))
                if sum(p.startswith("/stop?") for p in calls) == 2:
                    stopped.set()
            if path.startswith("/run?"):
                if name == "3":
                    ready.wait()
                    if not stopped.wait(60):
                        calls.append("upload timed out")
                return dict(job=name)
            if path.startswith("/job/"):
                ready.wait()
                if not stopped.wait(60):
                    calls.append("poll timed out")
                return dict(state="done", code=1, seconds=1, blood="1")
            if path.startswith("/stop?job="):
                if not stopped.wait(60):
                    calls.append("serial stop")
                return dict(stopped=[path[-1]], still=[])
            raise AssertionError(path)

        self.server.ask = ask
        self.run_.room = 3
        steps = [dict(self.step, name=n, db=n, weight=1) for n in "abcd"]
        with mock.patch.object(onhost, "threading", wraps=threading) as threads:
            threads.Condition = Turn
            with self.assertRaises(KeyboardInterrupt):
                self.run_.schedule(steps)
        self.assertCountEqual([p for p in calls if not p.startswith("/run?")],
                              ["/job/1", "/job/2", "/stop?job=1", "/stop?job=2", "/stop?job=3"])
        self.assertEqual(len(calls), 8)
        self.assertEqual([r["state"] for r in self.run_.lines], ["infra"] * 3)
        self.server.log.assert_not_called()

    def test_remote_stop_never_reads_a_previous_log_or_retries(self):
        for result in (dict(code=130), dict(code=1, stop="on request")):
            self.server.ask = mock.Mock(side_effect=[dict(job="a"), dict(result, state="done", seconds=0, output="stopped", blood="1")])
            self.run_.schedule([self.step])
            self.assertEqual(self.server.ask.call_count, 2)
            self.assertEqual(self.run_.lines[-1]["state"], "infra")
            self.assertIn("job stopped", self.run_.lines[-1]["reason"])
            self.server.log.assert_not_called()


class Pool(unittest.TestCase):
    """`fmci change --pool`, with a job server that only answers. `answers` has code and output by the script's, program's or mode's name."""

    @classmethod
    def setUpClass(cls):   # The tree does not change meanwhile: packed once.
        real, cls.packed = fmci.pack, {}
        fmci.pack = lambda src: cls.packed.get(src) or cls.packed.setdefault(src, real(src))
        cls.addClassCleanup(setattr, fmci, "pack", real)

    def judge(self, answers=None, args=(), files="apps/freemixd/package.blood"):
        test, sent, commands, answers = self, [], [], answers or {}

        class Server:
            machine = "bx_pool"

            def __init__(self, number, on):
                test.assertEqual(number, "12")

            def facts(self, here):
                return ["as the image"]

            def inside(self, command, timeout=60):
                commands.append(command)
                return ""

            def job(self, body, digest, **query):
                what = {"script": query.get("pkgs", "").rpartition("/")[2], "build": query.get("k")}.get(query["mode"], query["mode"])
                sent.append((what, query, body))
                left = answers.get(what, [(0, "")])
                code, self.said = left.pop(0) if len(left) > 1 else left[0]
                if what == "test" and not self.said:
                    self.said = "listed=0 picked=2 executed=2 passed=2 failed=0 skipped=0 refused=0\n"
                return dict(state="done", code=code, seconds=1.0, output=self.said, blood=query["blood"]), 3.0

            def log(self, slot, mode):
                return self.said.encode()

        old, out = (fmci.pool.Server, fmci.pool.zstd, fmci.RUNS, sys.stdout, sys.stderr), fmci.io.StringIO()
        with tempfile.TemporaryDirectory() as runs, open(os.devnull, "w") as nothing:
            fmci.pool.Server, fmci.pool.zstd, fmci.RUNS, sys.stdout, sys.stderr = Server, lambda tar: tar, runs, out, nothing
            try:
                code = fmci.main(["change", "--pool", "12", "--tree", os.path.dirname(TREE), "--base-src", os.path.dirname(TREE), "--files", files, *args])
            finally:
                fmci.pool.Server, fmci.pool.zstd, fmci.RUNS, sys.stdout, sys.stderr = old
        return code, out.getvalue(), sent, commands

    def test_it_sends_the_steps_of_the_pipeline_one_by_one(self):
        code, text, sent, commands = self.judge()
        steps = [s["name"] for s in plan.change(TREE, ["apps/freemixd/package.blood"], plan.pipeline("change"))[0]]
        self.assertEqual((code, text.split()[0]), (0, "GREEN"))
        self.assertIn("machine 12 of the pool, nothing started", text)
        self.assertEqual(len(sent), len(steps))
        self.assertEqual(sent[0][0], "check")   # The cheapest answer first.
        self.assertEqual({q["slot"] for _, q, _ in sent}, {"b12-fmci"})
        self.assertIn("mem_daemon.sh", [w for w, _, _ in sent])
        self.assertTrue(any("scratch/freemixd" in c for c in commands))
        self.assertIn("rm -rf /root/ws/b12-fmci/bin", commands)

    def test_a_failure_is_red_and_what_hangs_on_it_is_blocked(self):
        code, text, sent, _ = self.judge({"check": [(1, "error: x")]})
        self.assertEqual((code, len(sent)), (1, 1))
        self.assertIn("RED", text)
        code, text, sent, _ = self.judge({"mem_daemon.sh": [(1, "FAIL the daemon builds")]})
        self.assertEqual(code, 1)
        self.assertNotIn("daemon_smoke.sh", [w for w, _, _ in sent])
        self.assertRegex(text, r"blocked .*daemon_smoke.sh")

    def test_what_the_shared_machine_does_is_no_verdict(self):
        for said in ((-9, ""), (99, "service error: x"), (75, "NO VERDICT: memory"), (1, "error: an I/O fault")):
            code, text, _, _ = self.judge({"mem_daemon.sh": [said]})
            self.assertEqual((code, text[:10]), (4, "NO VERDICT"), said)

    def test_a_late_test_gets_its_second_try_with_more_time(self):
        late = "freemix.a.hostile: slow (depth 0, Direct) native\n  timeout cases=1: case timed out after 30000 ms\nlisted=0 picked=9 executed=9 passed=8 failed=1 skipped=0 refused=0\n"
        code, text, sent, _ = self.judge({"test": [(1, late), (0, "")]})
        tests = [q for w, q, _ in sent if w == "test"]
        self.assertEqual((code, tests[1]["k"], tests[1]["late"]), (0, "freemix.a.hostile: slow", 120))
        self.assertNotIn("late", tests[0])
        self.assertIn("flaky", text)

    def test_quality_is_judged_on_the_base_too(self):
        with tempfile.TemporaryDirectory() as base:
            os.makedirs(base + "/blood/apps/freemixd")
            with open(base + "/blood/apps/freemixd/package.blood", "w") as file:
                file.write("as it was")
            found = "\nNEW findings:\n  lint a  x.blood:3  old\n"
            code, text, sent, _ = self.judge({"quality.sh": [(1, found + "  lint b  y.blood:4  mine\n"), (1, found)]}, ["--base-src", base])
        self.assertEqual(code, 1)
        self.assertIn("lint b  y.blood  mine", text)
        slot, body = [(q["slot"], b) for w, q, b in sent if w == "quality.sh"][1]
        self.assertEqual(slot, "b12-fmci-base")
        with tarfile.open(fileobj=fmci.io.BytesIO(body)) as tar:
            self.assertEqual(tar.extractfile("blood/apps/freemixd/package.blood").read(), b"as it was")
            self.assertIn("blood/workspace.blood", tar.getnames())

    def test_a_change_from_outside_never_gets_there(self):
        with self.assertRaisesRegex(plan.Wrong, "other slots"), tempfile.TemporaryDirectory() as src:
            os.makedirs(src + "/.git")
            os.makedirs(src + "/blood")
            fmci.main(["change", "--pool", "12", "--untrusted", "--tree", src])

    def test_the_key_goes_to_a_machine_of_ours_only(self):
        with tempfile.TemporaryDirectory() as share:
            for name, text in (("pool", "12 work\n"), ("key", "k"), ("boat-12.id", "bx_1"), ("boat-12.8792", "https://evil.example")):
                with open(share + "/" + name, "w") as file:
                    file.write(text)
            old, fmci.pool.SHARE = fmci.pool.SHARE, share
            try:
                with self.assertRaises(fmci.pool.Lost):
                    fmci.pool.Server("12", None)
                with self.assertRaises(plan.Wrong):
                    fmci.pool.Server("99", None)
            finally:
                fmci.pool.SHARE = old


class Reading(unittest.TestCase):
    text = ("query-v2 test scope=local\nfreemix.a.one: with (words) (depth 0, Direct) vm\n  pass cases=1\n"
            "freemix.a.two (depth 1, Tape) native\n  fail cases=1: blood failure: assert failed\n\n  rerun: blood test\n"
            "listed=0 picked=2 executed=2 passed=1 failed=1 skipped=0 refused=0\n")

    def test_failed_tests_are_named(self):
        self.assertEqual(onhost.failed_tests(self.text), (["freemix.a.two"], []))
        late = self.text.replace("  fail cases=1: blood failure: assert failed", "  timeout cases=1: case timed out after 30000 ms")
        self.assertEqual(onhost.failed_tests(late), (["freemix.a.two"], ["freemix.a.two"]))
        self.assertEqual(onhost.SUMMARY.findall(self.text)[-1][4], "1")
        self.assertEqual(onhost.SUMMARY.findall("ok listed=0 picked=510 executed=328 passed=510 failed=0 skipped=0 refused=0 cached=182")[-1][7], "182")

    def test_a_smoke_script_runs_when_it_or_its_judge_in_python_changes(self):
        for file in ("wasm_daemon.sh", "wasm_daemon.py"):
            names = [s["name"] for s in plan.change(TREE, ["tools/e2e/" + file], plan.pipeline("change"))[0]]
            self.assertEqual(names.count("wasm_daemon.sh"), 1, file)
            self.assertNotIn("daemon_smoke.sh", names)

    def test_a_translation_alone_is_judged_by_the_language_scripts(self):
        names = {s["name"] for s in plan.change(TREE, ["locale/ar.po"], plan.pipeline("change"))[0]}
        self.assertLessEqual({"catalogs_smoke.sh", "cli_languages_smoke.sh", "tests"}, names)

    def test_the_alarm_for_refusal_words_runs_when_anything_that_it_reads_changes(self):
        read = {"refusal_words.tsv"}
        with open(os.path.join(TREE, "refusal_words.tsv"), encoding="utf-8") as file:
            for cells in (l.rstrip("\n").split("\t") for l in file):
                if cells[0] == "dir":
                    read.add(cells[1] + "/new.blood")
                if cells[0] in ("page", "table"):
                    read |= {t.split(":")[0] for t in cells[2 if cells[0] == "page" else 1].split()}
        self.assertGreater(len(read), 20)
        for file in sorted(read):
            steps = plan.change(TREE, [file], plan.pipeline("change"))[0]
            self.assertIn("apps/freemix-verify", [m for s in steps for m in s.get("members", [])], file)

    def test_the_judges_of_the_switcher_scripts_refuse_made_up_faults(self):
        for name in ("surface_parity.py", "overlay_outputs.py", "multiview_walls.py", "wall_load.py"):
            r = subprocess.run([sys.executable, "-B", "tools/e2e/" + name, "--self-test"], cwd=TREE, env=dict(os.environ, FM_BIN="-", FM_WORK="-"), capture_output=True, text=True)
            self.assertEqual(r.returncode, 0, r.stdout + r.stderr)

    def test_every_member_of_the_workspace_is_known(self):
        folders = {f for f, _ in plan.packages(TREE).values()}
        self.assertLessEqual({"pkgs/engine", "apps/freemixd", "vendor/psychoscript"}, folders)
        why = plan.change(TREE, ["vendor/psychoscript/package.blood"], plan.pipeline("change"))[1]
        self.assertGreater(why["members"], 1)

    def test_what_is_tried_again(self):
        def second(failed, late):
            """The command of the second attempt, or None."""
            run, asked = onhost.Run.__new__(onhost.Run), []
            run.job, run.note = dict(slot="s", members=["pkgs/a"], once=False), lambda **_: None
            first = dict(state="done", code=1, failed=failed, late=late, tests=dict(failed=len(failed)))
            run.attempt = lambda step, number, argv, limit: asked.append(list(argv)) or first
            run.step(dict(name="tests", kind="test", argv=["blood", "test"], members=["pkgs/a"], limit=9))
            return asked[1] if len(asked) > 1 else None

        self.assertNotIn("--timeout", " ".join(second(["a.b"], [])))
        self.assertIn("--timeout=x.hostile: y=120", second(["x.hostile: y", "a.b"], ["x.hostile: y"]))
        self.assertIsNone(second(["x.hostile: y"], []))   # It failed: a finding.
        self.assertIsNone(second(["freemix.persistence.z"], []))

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


class Installers(unittest.TestCase):
    """A script of tools/e2e runs on the machine of somebody who only wanted a test. It installs nothing: tools/e2e/present.sh.
    A name in a variable, or a download in Python, gets past any pattern: for those run_all.py puts traps first in PATH."""
    CALL = re.compile(r"""\b(?:apt-get|apt-cache|aptitude|add-apt-repository|debootstrap|npx|bunx|uvx|microdnf|easy_install|nix-env|corepack|dotnet-install|rustup-init)\b
        |-m[\s"',]*(?:pip|venv|ensurepip)\b|\bpacman\s+(?:-S|--sync)|\bgo\s+(?:install|get)\b|\bgo\s+run\s+\S*@|\bgit\b[^|;&]*?\s(?:clone|pull|fetch|submodule)\b
        |\b(?:docker|podman)\s+(?:[^|;&]*\s)?(?:pull|run|build|create|up)\b|\bdpkg\s+(?:[^|;&]*\s)?(?:-i|--install)\b|\brpm\s+(?:-[iUF]|--install|--upgrade)
        |\bblood\s+pkg\s+(?:fetch|add|update|lock|remove)\b|\bnpm\s+(?:[^|;&]*\s)?(?:i|x|exec)\b|\b(?:pnpm|yarn)\s+dlx\b|\bpipx\s+run\b|\bsnap\s+refresh\b|\bzypper\s+(?:[^|;&]*\s)?in\b
        |\bsh\s+\S*ci/peers|(?<!\|)\|\s*(?:sudo\s+)?(?:ba|da)?sh\b(?!\s+-c)|\$\{?\w+\}?["']?\s+(?:-\S+\s+)*install\b
        |\b(?:apt|dnf|yum|zypper|brew|snap|flatpak|pipx?[\d.]*|npm|pnpm|yarn|gem|cargo|rustup|apk|conda|uv)\b[\s"',]+(?:[^|;&]*?[\s"',])?(?:install|add|ci|update|upgrade|swap|download)\b""", re.X)
    # Any address outside this machine that a command is given. A script that has one may only be a script of ALLOWED.
    FETCH = re.compile(r"""\b(?:curl|wget)\b[^|;&]*(?:https?://(?!127\.|localhost|\[::1\]|\$)|\s["']?\$\{?\w*(?:URL|BASE|MIRROR)\b)|\burl(?:open|retrieve)\(\s*f?["']https?://(?!127\.|localhost|\[::1\]|%s|\{)
        |^\s*https?://(?!127\.|localhost)|\.package\(url:\s*"https?:|\s["']?https?://(?:github\.com|codeload\.|raw\.githubusercontent|registry\.npmjs|files\.pythonhosted|nodejs\.org|builds\.dotnet|archive\.|repo\.|deb\.)""", re.X)
    # The subject of these is a package manager inside a system of their own, or a cache of the toolchain. None starts that without FM_NETWORK=1.
    # What is excused is one command that begins so, and nothing else on its line.
    ALLOWED = {"install_smoke.sh": r'(?:! *)?(?:inside|box) |debootstrap .* trixie "\$BASE" ', "systems_smoke.sh": r"(?:quietly )?(?:inside|box) |ubuntu22\) oldest docker", "ubuntu_chromium.sh": None,
               "install_effects.sh": r'(?:! *)?(?:inside|box|command -v) |debootstrap .* trixie "\$ROOT" ',
               "rebuild_compare.sh": "again blood pkg fetch "}

    def lines(self, text):
        """The commands: without comments, and with a continued line as one."""
        text = re.sub(r"\\\n\s*", " ", text)
        return [l.strip() for l in text.split("\n") if l.strip() and not l.strip().startswith("#")]

    def commands(self, line):
        """The commands of one line, split at ; & and | where these are not quoted."""
        return [c.strip(" {}") for c in re.findall(r"""(?:"(?:\\.|[^"\\])*"|'[^']*'|\\.|\d?>&\d?|[^"';&|\\]|["'])+""", line)]

    def scripts(self):
        folder = os.path.join(TREE, "tools/e2e")
        for at, _, names in os.walk(folder):
            for name in sorted(names):
                if name.endswith((".sh", ".py", ".mjs", ".cjs", ".js", ".swift")):
                    with open(os.path.join(at, name), encoding="utf-8") as file:
                        yield os.path.relpath(os.path.join(at, name), folder), file.read()

    def calls(self, name, text):
        """The lines that install something, as a script of this name."""
        found, excused = [], self.ALLOWED.get(name)
        if name == "run_all.py":    # the names of the traps
            text = re.sub(r"(?ms)^REFUSED = .*?^def ", "def ", text)
        if name == "ubuntu_chromium.sh":    # what the guest runs itself
            text = re.sub(r"(?ms)<<'I'\n.*?^I$", "", text)
        for line in self.lines(text):
            line = re.sub(r"""\b(?:lacks|want)_packages\b[^|;&]*|echo "NEEDS [^"]*"|\b(?:fail|pass) "[^"$]*\"""", "", line)
            if self.CALL.search(line):
                rest = [c for c in self.commands(line) if self.CALL.search(c)] or [line]
                if not excused or not all(re.match(excused, c) for c in rest):
                    found.append("%s: %s" % (name, line[:160]))
        return found

    def test_no_script_installs_anything(self):
        found, seen = [], 0
        for name, text in self.scripts():
            seen += 1
            if name in self.ALLOWED:
                self.assertRegex(text, r"(?m)^asks_network ", name)
                self.assertRegex(text, r"(?m)^# With FM_NETWORK=1 it fetches .+ from .+ Without it, nothing\.$", name)
            found += self.calls(name, text)
        self.assertGreater(seen, 300)
        with open(os.path.join(TREE, "tools/e2e/MANIFEST.tsv"), encoding="utf-8") as file:
            rows = [line.rstrip("\n").split("\t") for line in file if not line.startswith("#")]
        self.assertEqual({r[0] for r in rows if "network" in (r + [""])[7].split(",")}, set(self.ALLOWED))
        self.assertEqual(found, [], "tools/e2e/present.sh has what to write in their place")

    def test_what_is_excused_is_one_command_and_not_its_line(self):
        for name, line in (("install_smoke.sh", "inside apt-get install -y ffmpeg"), ("install_smoke.sh", 'inside "apt-get update && apt-get install x" >y 2>&1 || fail "x"'),
                           ("rebuild_compare.sh", 'again blood pkg fetch >"$FM_WORK/fetch" 2>&1 || fail "x"')):
            self.assertEqual(self.calls(name, line), [], line)
        for name, line in (("install_smoke.sh", "inside true; apt-get install -y x"), ("install_smoke.sh", "inside apt-get install -y x && apt-get install y"), ("rebuild_compare.sh", "blood pkg fetch"),
                           ("other.sh", "inside apt-get install x"), ("other.sh", "sudo -n apt install x"), ("other.sh", "npm i x"), ("other.sh", "blood pkg fetch"), ("mac_sitting.sh", "blood pkg fetch"), ("other.mjs", 'execSync("npm install x")')):
            self.assertEqual(len(self.calls(name, line)), 1, line)

    def test_no_script_downloads_anything(self):
        found = ["%s: %s" % (name, line[:160]) for name, text in self.scripts() if name not in self.ALLOWED for line in self.lines(text)
                 if self.FETCH.search(re.sub(r"""\b(?:fail|pass|echo) "[^"$]*\"""", "", line))]
        self.assertEqual(found, [], "a row in tools/ci/peers.tsv and `peer_file` of tools/e2e/present.sh have what to write in their place")

    def test_an_installer_call_is_recognised(self):
        for line in ("apt-get -o DPkg::Lock::Timeout=180 install -y -qq chromium", "[ -x /bin/x ] || { apt update && apt install -y x; }", "sudo dnf -y install rpm", "snap install chromium", "pacman -Syu ffmpeg",
                     "python3 -m pip install -q mido", '"$D/bin/pip" install x', "pip3 install x", 'subprocess.run(["pip", "install", "x"])', '[sys.executable, "-m", "pip", "install", "x"]', "npm install --silent x",
                     "npx asc", "git clone -q https://x.example/y", 'git -C "$D" clone x', "cargo install x", "go install x@latest", "docker run x", "brew install x", "bash dotnet-install.sh", "debootstrap trixie x",
                     "A=apt; $A install -y x", '"$PM" install x', "npm i x", "npm exec x", "bunx x", "uvx x", "pipx run x", "python3 -mpip install x", "flatpak install x", "snap refresh x", "dpkg -i x.deb",
                     "dpkg --force-confold -i x.deb", "rpm -i x.rpm", "rpm -Uvh x.rpm", "zypper in x", "zypper -n in x", "pacman --sync x", "go run x@latest", "go get x", "git pull", "git fetch https://x.example/y",
                     "git submodule update --init", "blood pkg fetch", "docker compose up -d", "docker create x", "podman build .", 'curl "$X" | sh', "curl -s x | sudo bash", "sh tools/ci/peers.sh mcp"):
            self.assertRegex(line, self.CALL)
        for line in ("install -d -m 700 x", "install_desktop dbus pipewire", "web_install ip iproute2", 'pass "dnf installs the package"', "git describe --tags", "go on until the add button", "systemd-run --pipe x", "ip addr add 10.0.0.1/8 dev lo",
                     "[ -x ltcgen ] || sh tools/e2e/ltc_tools.sh || exit $?", "dpkg-query -W -f x", "dpkg -s x", "rpm -qp --requires x.rpm", "rpm -K x.rpm", "dpkg-deb -x x.deb y", "x | sh -c y"):
            self.assertNotRegex(line, self.CALL)
        for line in ('curl -sfL -o x "https://example.org/x"', 'curl -o x "$URL"', "wget $MODULE_URL", 'urllib.request.urlopen("https://example.org/x", timeout=5)', 'fetch keep.xml 12ab https://raw.githubusercontent.com/x/y',
                     'AXE = ("https://registry.npmjs.org/axe-core/-/x.tgz", "ab")'[6:].replace("(", " ")):
            self.assertRegex(line, self.FETCH)
        for line in ('curl -s "http://127.0.0.1:80/x"', 'urlopen("http://127.0.0.1:%d/" % port)', 'urlopen(url)'):
            self.assertNotRegex(line, self.FETCH)


class Peers(unittest.TestCase):
    """tools/ci/peers.sh: what a person fetches for the scripts, checked before it is used."""

    def rows(self):
        with open(os.path.join(TREE, "tools/ci/peers.tsv"), encoding="utf-8") as file:
            return [line.rstrip("\n").split("\t") for line in file if not line.startswith("#")]

    def test_every_file_has_a_sum_and_one_place(self):
        rows = self.rows()
        self.assertGreater(len(rows), 30)
        for peer, system, file, total, url in rows:
            self.assertRegex(total, r"\A(?:[0-9a-f]{64}|[0-9a-f]{128})\Z", url)
            self.assertRegex(system, r"\A(?:any|Linux-(?:x86_64|aarch64)|Darwin-(?:arm64|x86_64))\Z", url)
            self.assertRegex(url, r"\Ahttps?://\S+\Z")
            self.assertRegex(peer + "/" + file, r"\A[a-z0-9.-]+/[A-Za-z0-9._-]+\Z")
            fits = [r for r in rows if (r[0], r[2]) == (peer, file) and "any" in (system, r[1]) or r[:3] == [peer, system, file]]
            self.assertEqual(len(fits), 1, peer + "/" + file)

    def test_the_manifest_names_what_each_script_asks_for(self):
        self.assertEqual(needs.wrong_rows(TREE), [])
        asked = needs.peers(TREE)
        self.assertEqual(asked["tls_daemon.sh"], {"mediamtx", "ffmpeg-8.1"})                          # by a library, and by a function of another
        self.assertEqual(asked["mtc_kernel.sh"], {"mtc-tools", "guest-kernel"})                         # by a script that it runs
        self.assertEqual((asked["portal_wlroots.sh"], asked["pipewire_old.sh"]), ({"root-forky"}, {"root-noble"}))
        self.assertNotIn("companion", asked["vmix_clients.sh"])                                         # a function that it does not call

    def test_nothing_is_installed_without_a_check(self):
        for name in ("peers.sh", "peers_omt.sh"):
            with open(os.path.join(TREE, "tools/ci", name), encoding="utf-8") as file:
                text = "\n".join(Installers().lines(file.read()))
            self.assertNotRegex(text, r"\bgit\b.*\bclone\b|dotnet-install|(?:/root|/opt|/var/tmp|/usr/local)/")
            for line in text.split("\n"):
                if re.search(r"-m pip install|bin/pip.* install", line):
                    self.assertIn("--require-hashes", line)
                if "curl" in line and "http" in line:
                    self.fail(line)   # `files` fetches, and compares
                if re.search(r"\bquietly debootstrap\b", line):
                    self.assertIn("--force-check-gpg", line)
                if re.search(r"pull_image\.py", line):
                    self.assertIn("@sha256:", line)
        for name in ("peers_pptx.txt", "peers_mcp.txt", "peers_mtc.txt"):
            with open(os.path.join(TREE, "tools/ci", name), encoding="utf-8") as file:
                for line in Installers().lines(file.read()):
                    self.assertRegex(line, r"\A[a-z0-9-]+==[\w.]+(?: --hash=sha256:[0-9a-f]{64})+\Z")

    def fetch(self, body, *names):
        """peers.sh with a stand-in for curl, which writes `body`: the exit code, what it says, and the files it leaves."""
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(root + "/bin")
            with open(root + "/bin/curl", "w", encoding="utf-8") as file:
                file.write('#!/bin/sh\nwhile [ "$1" != -o ]; do shift; done\nprintf %%s "%s" >"$2"\n' % body)
            os.chmod(root + "/bin/curl", 0o755)
            run = subprocess.run(["sh", "tools/ci/peers.sh", *names], cwd=TREE, env=dict(os.environ, FM_PEERS=root + "/peers", PATH=root + "/bin:" + os.environ["PATH"]), capture_output=True, text=True)
            left = sorted(os.path.relpath(os.path.join(at, n), root + "/peers") for at, folders, files in os.walk(root + "/peers") for n in files + [f for f in folders if f.startswith(".")])
            return run.returncode, run.stdout, left

    def test_a_file_with_another_sum_is_not_kept(self):
        code, said, left = self.fetch("something else", "hls-js")
        self.assertEqual((code, left), (1, []))
        self.assertIn("is not the file we know", said)
        code, said, left = self.fetch("x", "no-such-peer")
        self.assertEqual((code, left), (1, []))
        self.assertIn("there is no peer no-such-peer", said)

    @unittest.skipUnless(shutil.which("flock"), "no flock")
    def test_two_do_not_work_in_one_folder(self):
        with tempfile.TemporaryDirectory() as peers:
            held = os.open(peers, os.O_RDONLY)
            fcntl.flock(held, fcntl.LOCK_EX)
            run = subprocess.run(["sh", "tools/ci/peers.sh", "hls-js"], cwd=TREE, env=dict(os.environ, FM_PEERS=peers), capture_output=True, text=True)
            os.close(held)
            self.assertEqual((run.returncode, os.listdir(peers)), (1, []))
            self.assertIn("another peers.sh is at work", run.stdout)

    def test_a_script_compares_the_sum_at_each_use(self):
        with tempfile.TemporaryDirectory() as peers:
            ask = lambda: subprocess.run(["sh", "-c", '. tools/e2e/present.sh; peer_file axe-core axe.tgz; echo "$PEER_FILE"'], cwd=TREE, env=dict(os.environ, FM_PEERS=peers), capture_output=True, text=True)
            self.assertEqual(ask().returncode, 77)
            self.assertIn("NEEDS %s/axe-core, which `sh tools/ci/peers.sh axe-core` makes" % peers, ask().stdout)
            os.makedirs(peers + "/axe-core")
            with open(peers + "/axe-core/axe.tgz", "w", encoding="utf-8") as file:
                file.write("something else")
            said = ask()
            self.assertEqual(said.returncode, 1)
            self.assertIn("is not the file we know", said.stdout)


class DaemonLog(unittest.TestCase):
    """A line of the daemon's log comes a moment after what it tells of."""
    def later(self, path, words):
        def write():
            with open(path, "a", encoding="utf-8") as file:
                file.write(words + "\n")

        timer = threading.Timer(0.5, write)
        timer.start()
        self.addCleanup(timer.join)

    def test_a_script_waits_for_a_line_and_gets_the_log_without_it_at_the_limit(self):
        loader = importlib.machinery.SourceFileLoader("daemon_log", os.path.join(TREE, "tools/e2e/daemon_log.py"))
        module = importlib.util.module_from_spec(importlib.util.spec_from_loader("daemon_log", loader))
        loader.exec_module(module)
        with tempfile.TemporaryDirectory() as root:
            path = root + "/daemon.log"
            open(path, "w").close()
            self.later(path, "4 pages were drawn")
            self.assertIn("4 pages were drawn", module.wait(path, "4 pages", lambda text: text.count("drawn") == 1, limit=60))
            self.assertNotIn("5 pages", module.wait(path, "5 pages", limit=0.3))

    def test_a_shell_script_waits_as_well(self):
        with tempfile.TemporaryDirectory() as root:
            open(root + "/daemon.log", "w").close()
            self.later(root + "/daemon.log", "outputs waiting: 1")
            body = '. tools/e2e/lib.sh; trap - EXIT; sleep() { command sleep 0.01; [ "$1" != 0.2 ] || [ -s "$LOG" ] || command sleep 0.2; }; logged "outputs waiting" || exit 3; ! logged "[never]" || exit 4'
            done = subprocess.run(["sh", "-c", body], cwd=TREE, env=dict(os.environ, FM_BIN=root, FM_WORK=root), capture_output=True, text=True, timeout=120)
            self.assertEqual(done.returncode, 0, done.stdout + done.stderr)


class ProgramFilm(unittest.TestCase):
    """program_film.py, which every script asks that judges a recording."""

    def setUp(self):
        self.dir = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.dir)
        loader = importlib.machinery.SourceFileLoader("program_film", os.path.join(TREE, "tools/e2e/program_film.py"))
        self.film = importlib.util.module_from_spec(importlib.util.spec_from_loader("program_film", loader))
        loader.exec_module(self.film)

    def session(self, name, began, *rows):
        """`rows`: file, recorder, take, why it ended"""
        for row in rows:
            os.makedirs(os.path.dirname(os.path.join(self.dir, row[0])), exist_ok=True)
            open(os.path.join(self.dir, row[0]), "w").close()
        files = [dict(file=file, role={"Program": {"recorder": recorder}}, take=take, part=1, reason=reason) for file, recorder, take, reason in rows]
        with open(os.path.join(self.dir, "freemix-session-%s.json" % name), "w", encoding="utf-8") as out:
            out.write(json.dumps(dict(start_unix_ms=began, files=files)))

    def parts(self, name):
        return [os.path.basename(p) for p in self.film.film_parts(os.path.join(self.dir, name))]

    def test_a_film_that_went_on_in_another_file_is_never_judged_by_one(self):
        self.session("1", 1, ("air.mkv", 1, 1, "next_file"), ("clean.mkv", 2, 2, "stopped"), ("air-002.mkv", 1, 3, "next_file"), ("air-003.mkv", 1, 4, "stopped"))
        for name in ("air.mkv", "air-002.mkv", "air-003.mkv"):   # a dictionary made from the manifest has the last one
            self.assertEqual(self.parts(name), ["air.mkv", "air-002.mkv", "air-003.mkv"])
            with self.assertRaisesRegex(SystemExit, "FAIL .* air.mkv, air-002.mkv, air-003.mkv"):
                self.film.whole_film(os.path.join(self.dir, name))
        clean = os.path.join(self.dir, "clean.mkv")
        self.assertEqual((self.film.whole_film(clean), self.film.film_fault(clean)), (clean, ""))

    def test_a_stop_ends_a_film_and_a_full_disk_does_not(self):
        self.session("1", 1, ("a.mp4", 1, 1, "stopped"), ("a-002.mp4", 1, 2, "stopped"))
        self.assertEqual((self.parts("a.mp4"), self.parts("a-002.mp4")), (["a.mp4"], ["a-002.mp4"]))
        self.session("2", 2, ("b.mp4", 1, 7, "disk_full"), ("spare/b-part002.mp4", 1, 7, "stopped"))
        self.assertEqual(self.parts("b.mp4"), ["b.mp4", "b-part002.mp4"])

    def test_an_encoder_that_ended_does_not_end_the_film(self):
        """iso_session.blood: match_file_ends closes the file with the encoder's own reason before session_ended can say next_file, and
        SessionLog.found makes recording_gap of a next_file whose file has holes."""
        for why in ("ffmpeg_exited", "fell_behind", "recording_gap"):
            self.session("1", 1, ("air.mkv", 1, 1, why), ("air-002.mkv", 1, 2, "stopped"))
            self.assertEqual(self.parts("air.mkv"), ["air.mkv", "air-002.mkv"], why)
            with self.assertRaisesRegex(SystemExit, "FAIL .* air.mkv, air-002.mkv"):
                self.film.whole_film(os.path.join(self.dir, "air.mkv"))

    def test_the_manifest_of_a_daemon_whose_encoders_were_stopped_and_killed(self):
        """program_film.session.json is what the daemon wrote in recorder_late.sh: the first encoder was stopped, the second one killed."""
        shutil.copy(os.path.join(TREE, "tools/ci/program_film.session.json"), os.path.join(self.dir, "freemix-session-1.json"))
        three = ["run1.mp4", "run1-002.mp4", "run1-003.mp4"]
        for name in [*three, "second1.mp4"]:
            open(os.path.join(self.dir, name), "w").close()
        for name in three:
            self.assertEqual(self.parts(name), three)
        self.assertEqual(self.film.film_fault(os.path.join(self.dir, "second1.mp4")), "")

    def test_a_single_file_that_was_not_stopped_lacks_a_part(self):
        for why, wrong in (("recording_gap", True), ("next_file", True), ("ffmpeg_exited", True), ("stopped", False), ("interrupted", False), (None, False)):
            self.session("1", 1, ("air.mkv", 1, 1, why))
            self.assertEqual(bool(self.film.film_fault(os.path.join(self.dir, "air.mkv"))), wrong, why)

    def test_the_reason_comes_with_what_to_do(self):
        for why, words in (("next_file", "repeat on a quiet machine"), ("fell_behind", "repeat on a quiet machine"), ("ffmpeg_exited", "see the daemon's log"), ("low_space", "low_space")):
            for rows in ([("air.mkv", 1, 1, why)], [("air.mkv", 1, 1, why), ("air-002.mkv", 1, 2, "stopped")]):
                self.session("1", 1, *rows)
                self.assertRegex(self.film.film_fault(os.path.join(self.dir, "air.mkv")), why + ".*" + words if words != why else why)

    def test_the_order_is_that_of_the_takes_and_a_file_that_is_gone_is_a_failure(self):
        self.session("1", 1, ("air-002.mkv", 1, 2, "stopped"), ("air.mkv", 1, 1, "next_file"))
        self.assertEqual(self.parts("air.mkv"), ["air.mkv", "air-002.mkv"])
        os.remove(os.path.join(self.dir, "air-002.mkv"))
        with self.assertRaisesRegex(SystemExit, "FAIL .* names air-002.mkv, which is not there"):
            self.parts("air.mkv")

    def test_the_newest_session_with_that_name_counts_and_none_is_a_failure(self):
        self.session("1", 1, ("a.mp4", 1, 1, "next_file"), ("a-002.mp4", 1, 2, "stopped"))
        self.session("2", 2, ("a.mp4", 1, 1, None))   # recorded again under the same name; its daemon was killed
        self.assertEqual(self.parts("a.mp4"), ["a.mp4"])
        with self.assertRaisesRegex(SystemExit, "no session manifest"):
            self.parts("other.mp4")

    def test_every_script_that_reads_its_recording_asks(self):
        self.assertEqual(outside.wrong_films(TREE), [])
        os.makedirs(os.path.join(self.dir, "tools/e2e"))
        for name, text, wrong in (("a.py", 'run("--record-program", film)\njudge(film)\n', 1), ("a.py", 'run("--record-program", film)\njudge(whole_film(film))\n', 0),
                                  ("a.py", "# --record-program\n", 0), ("a.py", "judge(d.record)\n", 1), ("a.py", "judge(whole_film(d.record))\n", 0),
                                  ("a.sh", "serve --record-program \"$FM_WORK/a.mkv\"\nFILE=$(film \"$FM_WORK/a.mkv\")\n", 0), ("wall_load.py", "judge(1)\n", 1),
                                  ("a.sh", "FILE=$(find \"$FM_WORK\" -name 'a*.mkv' | head -1)\n", 1)):
            path = os.path.join(self.dir, "tools/e2e", name)
            with open(path, "w", encoding="utf-8") as out:
                out.write(text)
            self.assertEqual(len(outside.wrong_films(self.dir)), wrong, text)
            os.remove(path)


class OutsideChanges(unittest.TestCase):
    """What a script changes outside its work folder is known, and goes back."""

    def judge(self, body, marks="-", head="", library="l.sh", **files):
        """What is wrong with a tree that has this one script."""
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(root + "/tools/e2e")
            shutil.copy(os.path.join(TREE, "tools/e2e/present.sh"), root + "/tools/e2e")
            for name, text in dict({"x.sh": "#!/bin/sh\n" + head + ". tools/e2e/present.sh\n" + body + "\n"}, **{k.replace("_", "."): v for k, v in files.items()}).items():
                with open(root + "/tools/e2e/" + name, "w", encoding="utf-8") as file:
                    file.write(text)
            with open(root + "/tools/e2e/MANIFEST.tsv", "w", encoding="utf-8") as file:
                file.write("#library %s\n#library present.sh\nx.sh\t-\t-\t1\t-\tci\tcheck\t%%s\n" % library % marks)
            return outside.wrong_rows(root)

    def test_every_script_that_changes_the_machine_says_so(self):
        self.assertEqual(outside.wrong_rows(TREE), [])
        self.assertGreater(len(outside.outside(TREE)), 20)

    def test_a_script_that_does_not_say_so_is_refused(self):
        for body in ("echo x >>/etc/hosts", 'cp a "/etc/ssl/certs/x.crt"', "touch /etc/x", "A=$(mktemp -d /tmp/x.XXXX)", "A=$(mktemp -d)", "borrow_user x -m", "borrow_address 10.0.0.1", "borrow_module uhid || true",
                     "borrow_disks", "ip netns add x", "ROOTS=/etc/ssl/certs/x\ncat a >>\"$ROOTS\"", "echo x >/sys/fs/cgroup/y", ". tools/e2e/l.sh", "python3 -B tools/e2e/p.py"):
            wrong = self.judge(body, l_sh="echo x >/etc/hosts\n", p_py='import tempfile\nA = tempfile.mkdtemp()\n')
            self.assertTrue(any("MANIFEST.tsv says that it changes []" in w for w in wrong), (body, wrong))
            self.assertTrue(any("its head does not say" in w for w in wrong), (body, wrong))
            self.assertFalse(any(w.startswith("l.sh") for w in wrong), "every line of #library counts")

    def test_a_library_line_cannot_hide_a_script(self):
        for library in ("l.sh x.sh", "l.sh  # as x.sh does"):
            wrong = self.judge("echo x >>/etc/hosts", library=library)
            self.assertIn("x.sh has a row in MANIFEST.tsv and is also in a #library line", wrong)
        self.assertTrue(any("MANIFEST.tsv says that it changes []" in w for w in self.judge("echo x >>/etc/hosts", library="l.sh\n#libraryish x.sh")))

    def test_some_things_no_script_may_do(self):
        for body in ("useradd x", "id x || useradd -m x", "modprobe uhid", "ip addr add 10.0.0.1/32 dev lo", "mkdir -p /opt/fm-sql", "mkdir -p /var/tmp/fm-x", "echo x >/root/y", 'A=/usr/local/x\nrm -rf "$A/y"'):
            self.assertTrue(any("may not do this" in w for w in self.judge(body)), body)

    def test_a_script_that_says_so_passes_and_one_that_says_too_much_does_not(self):
        head = outside.HEAD + "/etc/hosts, and puts it back at its end.\n"
        good = "trap 'cat \"$FM_WORK/kept\" >/etc/hosts' EXIT\necho x >>/etc/hosts"
        self.assertEqual(self.judge(good, "quiet,changes:hosts", head), [])
        self.assertEqual(len(self.judge("true", "changes:hosts", head)), 2)
        self.assertEqual(len(self.judge(good, "changes:hosts,changes:user", head)), 1)

    def test_python_that_writes_outside_is_seen_and_a_path_in_a_text_is_not(self):
        for line, wrong in (('Path("/etc/x").write_text("a")', True), ('open("/etc/x", "w").write("a")', True), ('shutil.copy(a, "/etc/x")', True),
                            ('grant.write_text(json.dumps(dict(program="/usr/bin/x")))', False), ('(state / "x").write_bytes(b"/etc/x")', False), ('Path("/etc/x").read_text()', False)):
            self.assertEqual(bool(self.judge("python3 -B tools/e2e/p.py", p_py=line + "\n")), wrong, line)

    def test_its_own_machine_or_folder_is_no_change(self):
        for body in ('mkdir -p "$FM_WORK/tmp/x"', 'cp a "$ROOT/etc/hosts"', "echo x >/dev/null 2>&1", 'box sh -c "echo x >/etc/hosts"', '# useradd x', 'fail "write to >/etc/hosts"', "exec unshare -n -m sh x.sh\nip addr add 10.0.0.1/8 dev lo\nmkdir -p /run/dbus",
                     'tee "$FM_WORK/etc/x"', "cat /etc/hosts >\"$FM_WORK/kept\"", "modprobe -n uhid", 'A=$(mktemp -d "$FM_WORK/x.XXXX")'):
            self.assertEqual(self.judge(body), [], body)

    def test_a_clean_up_also_runs_after_a_failure_and_when_stopped(self):
        self.assertEqual(outside.unfinished(TREE), [])
        traps = "trap 'kill $pids' EXIT\ntrap 'exit 143' TERM\n"
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(root + "/tools/e2e")
            for body, wrong in (("trap 'code=$?; (exit $code); finish' EXIT\ntrap 'exit 143' TERM\n", 1), ("trap 'code=$?; set +e; (exit $code); finish' EXIT\ntrap 'exit 143' TERM\n", 0),
                                ('leave() {\n    (exit "$code")\n    cleanup\n}\n', 1), ('leave() {\n    set +e\n    (exit "$code")\n    cleanup\n}\n', 0),
                                ('fail "no picture (exit $CODE)"\n', 0),
                                ("trap give_back EXIT\nborrow_module uhid\n", 1), ("trap give_back EXIT\ntrap 'exit 143' TERM\nborrow_module uhid\n", 0),
                                ("trap - EXIT INT TERM\ntrap give_back EXIT\nborrow_module uhid\n", 1),
                                ("trap 'kill $pids' EXIT\n", 1), ("trap 'kill $pids' EXIT\ntrap 'exit 143' TERM\n", 0),
                                (traps + "FM=1 timeout 40 python3 x.py >o 2>&1 || {\n", 1), (traps + "timeout -k 5 40 python3 x.py\n", 1), (traps + "A=$(timeout 4 x)\n", 1),
                                (traps + "FM=1 timeout --foreground 40 python3 x.py >o 2>&1 || {\n", 0), (traps + "timeout 40 python3 x.py >o 2>&1 &\n", 0),
                                (traps + "exec timeout 40 python3 x.py\n", 0), ("timeout 40 python3 x.py\n", 0)):
                with open(root + "/tools/e2e/x.sh", "w", encoding="utf-8") as file:
                    file.write(body)
                self.assertEqual(len(outside.unfinished(root)), wrong, body)

    @unittest.skipUnless(shutil.which("timeout"), "no timeout here")
    def test_a_stopped_script_gives_back_while_its_program_runs(self):
        """What run_all.py does to a script that runs too long. The 60 s are for a busy machine; nothing is judged by them but a script that never ends."""
        with tempfile.TemporaryDirectory() as work:
            with open(work + "/x.sh", "w", encoding="utf-8") as file:
                file.write('. tools/e2e/lib.sh\ngive_back() { rm "$FM_WORK/taken"; }\n: >"$FM_WORK/taken"\ntimeout --foreground 200 sh -c \': >"$FM_WORK/up"; exec sleep 200\'\n')
            script = subprocess.Popen(["sh", work + "/x.sh"], cwd=TREE, env=dict(os.environ, FM_WORK=work, FM_BIN=work), start_new_session=True)
            try:
                while not os.path.exists(work + "/up"):
                    self.assertIsNone(script.poll())
                    time.sleep(0.05)
                os.killpg(script.pid, signal.SIGTERM)
                self.assertEqual(script.wait(60), 143)
            finally:
                try:
                    os.killpg(script.pid, signal.SIGKILL)
                except ProcessLookupError:
                    pass
            self.assertFalse(os.path.exists(work + "/taken"))

    def test_a_script_ends_only_programs_of_its_own_run(self):
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(root + "/tools/e2e")
            for body, wrong in (('pkill -KILL -f "$FM_BIN/freemixd" 2>/dev/null || true\n', 1), ("killall freemixd\n", 1), ("x || { pkill -x freemixd; }\n", 1),
                                ('pkill -KILL -f "$FM_BIN/freemixd serve $FM_WORK" || true\n', 1), ('pkill -KILL -f "$FM_WORK/x" || true\n', 0), ('pkill -u "$WHO" -x pipewire\n', 0), ("box pkill -TERM -x freemixd\n", 0), ("command -v pkill >/dev/null || exit 77\n", 0)):
                with open(root + "/tools/e2e/x.sh", "w", encoding="utf-8") as file:
                    file.write(body)
                self.assertEqual(len(outside.unfinished(root)), wrong, body)

    @unittest.skipUnless(os.path.isdir("/proc/self") and shutil.which("pgrep"), "needs /proc and pgrep")
    def test_end_own_ends_a_program_by_its_run_and_its_name(self):
        with tempfile.TemporaryDirectory() as root:
            program = root + "/fm-end-own"
            # Ubuntu's sleep is a coreutils applet: a copy named fm-end-own exits at once.
            source = program + ".c"
            with open(source, "w", encoding="utf-8") as file:
                file.write("#include <unistd.h>\nint main(void) { pause(); return 0; }\n")
            built = subprocess.run(["cc", "-o", program, source], capture_output=True, text=True)
            self.assertEqual(built.returncode, 0, built.stderr)
            clean = {"PATH": os.environ["PATH"]}
            mine, other = root + "/run.1", root + "/run.10"
            started = {
                "mine by its environment": subprocess.Popen([program], env=dict(clean, FM_WORK=mine)),
                "mine in a folder below": subprocess.Popen([program], env=dict(clean, FM_WORK=mine + "/3")),
                "of a run whose name begins the same": subprocess.Popen([program], env=dict(clean, FM_WORK=other)),
                "of nobody": subprocess.Popen([program], env=clean),
                "another program of mine": subprocess.Popen(["sleep", "60"], env=dict(clean, FM_WORK=mine, SAID=program)),
            }
            try:
                call = lambda folder: subprocess.run(["sh", "-euc", '. tools/e2e/present.sh; end_own "$0" fm-end-own', folder], cwd=TREE, check=True, timeout=120)
                call(""); call("/"); call(mine)
                for name in ("mine by its environment", "mine in a folder below"):
                    self.assertEqual(started[name].wait(20), -9, name)
                self.assertEqual([n for n, p in started.items() if p.poll() is None], ["of a run whose name begins the same", "of nobody", "another program of mine"])
            finally:
                for p in started.values():
                    p.kill()
                    p.wait()

    def test_what_is_borrowed_goes_back_and_what_was_there_stays(self):
        with tempfile.TemporaryDirectory() as root:
            for name, body in (("id", '[ "$1" != -u ] || exec /usr/bin/id -u; grep -qx "$1" "$W/users"'), ("useradd", 'for u in "$@"; do :; done; echo "$u" >>"$W/users"'),
                               ("userdel", 'grep -vx "$2" "$W/users" >"$W/new"; mv "$W/new" "$W/users"'), ("pkill", "exit 1"),
                               ("ip", 'case $2 in show) sed "s|.*| inet &/32 |" "$W/lo" ;; add) echo "${3%/32}" >>"$W/lo" ;; del) grep -vx "${3%/32}" "$W/lo" >"$W/new"; mv "$W/new" "$W/lo" ;; esac'),
                               ("modprobe", 'if [ "$1" = -r ]; then echo "$2" >>"$W/unloaded"; else [ "$1" = there ]; fi')):
                with open(os.path.join(root, name), "w", encoding="utf-8") as file:
                    file.write("#!/bin/sh\n" + body + "\n")
                os.chmod(os.path.join(root, name), 0o755)
            for name, line in (("users", "old\n"), ("lo", "127.0.0.1\n10.0.0.9\n")):
                with open(os.path.join(root, name), "w", encoding="utf-8") as file:
                    file.write(line)
            body = """set -eu; . tools/e2e/present.sh; trap give_back EXIT
                borrow_user old -m; borrow_user new -m; borrow_address 10.0.0.9; borrow_address 10.0.0.1
                borrow_module there; borrow_module missing && exit 9
                cat "$W/users" "$W/lo"; false"""
            run = subprocess.run(["sh", "-c", body], cwd=TREE, env=dict(os.environ, W=root, PATH=root + ":" + os.environ["PATH"]), capture_output=True, text=True)
            self.assertEqual((run.returncode, run.stdout.split()), (1, ["old", "new", "127.0.0.1", "10.0.0.9", "10.0.0.1"]), run.stderr)
            left = {}
            for name in ("users", "lo", "unloaded"):
                with open(os.path.join(root, name), encoding="utf-8") as file:
                    left[name] = file.read().split()
            self.assertEqual(left, {"users": ["old"], "lo": ["127.0.0.1", "10.0.0.9"], "unloaded": ["there"]})


class Traps(unittest.TestCase):
    """run_all.py: an installer that a script starts by any spelling fails the run."""

    def run_script(self, body, **env):
        with tempfile.TemporaryDirectory() as root:
            os.makedirs(os.path.join(root, "tools/e2e"))
            with open(os.path.join(root, "tools/e2e/x.sh"), "w", encoding="utf-8") as file:
                file.write(body)
            row = dict(script="x.sh", executables="-", why="", kind="check")
            out = os.path.join(root, "out")
            os.makedirs(os.path.join(out, "logs"))
            clean = {k: v for k, v in os.environ.items() if k != "FM_NETWORK"}
            with mock.patch.object(run_all, "ROOT", root), mock.patch.object(run_all, "busy", return_value=0), mock.patch.object(run_all, "sweep", return_value=[]), mock.patch.dict(os.environ, dict(clean, **env), clear=True):
                return run_all.run(row, out, root, 60, False)

    def test_a_call_fails_the_run_however_it_is_spelled_and_whatever_the_script_says(self):
        for body in ("A=apt; $A install -y x || true\necho PASS x\n", "apt-get -qq install x >/dev/null 2>&1\necho NEEDS x; exit 77\n", "sh -c 'npm i x' || echo PASS x\n", "python3 -c 'import subprocess; subprocess.run([\"snap\", \"install\", \"x\"])'; echo PASS x\n"):
            said = self.run_script(body)
            self.assertEqual(said["result"], "FAIL", body)
            self.assertIn("it called an installer: ", said["reason"])

    def test_the_work_folder_is_nobody_elses_to_change_whatever_the_umask(self):
        """freemixd refuses a file whose folder others can change, and 0002 is the umask of a person on Ubuntu."""
        old = os.umask(0o002)
        try: said = self.run_script("""python3 -c 'import os; m = os.stat(os.environ["FM_WORK"]).st_mode & 0o777; print("FAIL" if m & 0o022 else "PASS", oct(m)); exit(m & 0o022 != 0)'""")
        finally: os.umask(old)
        self.assertEqual(said["result"], "PASS", said)

    @unittest.skipUnless(shutil.which("git"), "no git")
    def test_git_works_but_for_what_it_fetches(self):
        self.assertEqual(self.run_script("git --version && echo PASS x\n")["result"], "PASS")
        self.assertIn("git clone y", self.run_script("git clone y; echo PASS x\n")["reason"])

    def test_only_a_script_that_asks_may_install_and_only_when_a_person_allows_it(self):
        asks = '# asks_network\n. "$TREE/tools/e2e/present.sh"\nasks_network "x"\ncase "$PATH" in */traps:*) echo FAIL; exit 1 ;; esac\necho PASS x\n'
        self.assertEqual(self.run_script(asks, TREE=TREE, FM_NETWORK="1")["result"], "PASS")
        self.assertEqual(self.run_script(asks, TREE=TREE)["result"], "SKIP")
        self.assertEqual(self.run_script("# asks_network x\napt install x; echo PASS x\n", FM_NETWORK="1")["result"], "FAIL")

    def test_a_folder_that_others_may_write_is_not_run(self):
        with tempfile.TemporaryDirectory() as peers:
            os.makedirs(os.path.join(peers, "a/b"))
            ask = lambda: subprocess.run(["sh", "-c", '. tools/e2e/present.sh; want_peer a b; echo there'], cwd=TREE, env=dict(os.environ, FM_PEERS=peers), capture_output=True, text=True)
            self.assertEqual((ask().returncode, ask().stdout), (0, "there\n"))
            for folder in (peers, os.path.join(peers, "a")):
                os.chmod(folder, 0o777)
                said = ask()
                self.assertEqual(said.returncode, 77, said.stderr)
                self.assertIn("NEEDS %s to belong to root or to this user" % folder, said.stdout)
                os.chmod(folder, 0o700)


if __name__ == "__main__":
    unittest.main()
