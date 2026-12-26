"""python3 -P tools/ci/test_jobserver.py, from blood/. The admission rules, with a clock and a memory of its own; needs no machine."""
import importlib.util
import os
import shutil
import tempfile
import threading
import time
import unittest
import urllib.error
import urllib.request

spec = importlib.util.spec_from_file_location("jobserver", os.path.join(os.path.dirname(os.path.abspath(__file__)), "image", "jobserver.py"))
js = importlib.util.module_from_spec(spec)
spec.loader.exec_module(js)


class Machine:
    """16 GiB. Jobs take what `used` says."""

    def __init__(self, most=3, total=15900):
        self.now, self.used, self.other, self.total = 0.0, {}, 600, total
        self.gate = js.Admission(most, lambda: (total, total - self.other - sum(self.used.values())), lambda: dict(self.used), lambda: self.now)

    def send(self, name, weight):
        self.gate.enter(name, weight, dict(slot=name, port=8792, what="x"))
        return self.gate.step()

    def end(self, name):
        self.gate.leave(name)
        self.used.pop(name, None)
        return self.gate.step()


class Rules(unittest.TestCase):
    def test_two_daemon_builds_run_one_after_the_other(self):
        m = Machine()
        self.assertEqual(m.send("a", js.DAEMON), ["a"])
        self.assertEqual(m.send("b", js.DAEMON), [])
        self.assertEqual(m.gate.show()["queue"][0]["position"], 1)
        self.assertIn("running jobs hold", m.gate.show()["queue"][0]["why"])
        self.assertEqual(m.end("a"), ["b"])

    def test_weights_of_running_jobs_count_before_they_use_the_memory(self):
        m = Machine()
        m.send("a", js.LINT)
        self.assertEqual(m.send("b", js.DAEMON), [])   # `a` has taken nothing yet; b must wait all the same.

    def test_a_job_that_takes_more_than_its_weight_holds_others_back(self):
        m = Machine()
        m.send("a", js.SCRIPT)
        m.used["a"] = 11000
        self.assertEqual(m.send("b", 5120), [])
        self.assertIn("are free", m.gate.show()["queue"][0]["why"])

    def test_small_jobs_pass_a_heavy_one_but_not_for_ever(self):
        m = Machine()
        m.send("a", js.LINT)
        m.send("heavy", js.DAEMON)
        self.assertEqual(m.send("small", js.SMALL), ["small"])
        self.assertEqual(m.send("suite", js.SCRIPT), [])
        m.end("small")
        m.now = js.Admission.PATIENCE + 1
        self.assertEqual(m.send("late", js.SMALL), [])
        self.assertEqual(m.end("a"), ["heavy", "suite", "late"])   # In order, and all three fit.

    def test_never_more_than_most(self):
        m = Machine(most=1)
        self.assertEqual(m.send("a", 1) + m.send("b", 1), ["a"])

    def test_memory_that_is_not_ours_does_not_stop_an_idle_machine_for_ever(self):
        m = Machine()
        m.other = 9000
        self.assertEqual(m.send("a", js.DAEMON), ["a"])

    def test_weights(self):
        for want, call in ((js.DAEMON, ("build", ["freemixd_main.main"], False)), (js.DAEMON, ("script", ["tools/e2e/mem_daemon.sh"], False)),
                           (js.LINT, ("script", ["tools/e2e/quality.sh"], False)), (js.SMALL, ("check", ["pkgs/clock"], False)),
                           (13600, ("test", ["pkgs/clock", "apps/freemixd"], False)), (8448, ("test", ["apps/freemix-cli"], False)), (js.CHECK, ("check", [], True)), (js.WHOLE, ("test", [], True)), (js.SCRIPT, ("test", ["pkgs/clock"], False))):
            self.assertEqual(js.weigh(*call), want, call)
        self.assertLess(max(js.DAEMON, js.WHOLE), Machine().gate.room())


class Requests(unittest.TestCase):
    """Over HTTP, one job of each kind: image 3 answered 502 to every script."""

    def test_each_kind_of_job_is_taken_and_a_bad_one_is_refused(self):
        taken, real = [], js.run
        js.run = lambda job, slot, mode, *rest: taken.append(mode)
        server = js.http.server.ThreadingHTTPServer(("127.0.0.1", 0), js.H)
        threading.Thread(target=server.serve_forever, daemon=True).start()
        with tempfile.NamedTemporaryFile("w+") as file:
            file.write("k" * 40)
            file.flush()
            js.KEYS_FILE = file.name

            def send(query, key="k" * 40):
                request = urllib.request.Request("http://127.0.0.1:%d/run?slot=a&%s" % (server.server_port, query), data=b"x", headers={"X-Fm-Key": key})
                try:
                    with urllib.request.urlopen(request, timeout=10) as answer:
                        return answer.status
                except urllib.error.HTTPError as error:
                    error.close()
                    return error.code

            try:
                for query in ("mode=check&pkgs=", "mode=test&pkgs=pkgs/clock", "mode=test&pkgs=pkgs/clock&k=a&late=120", "mode=build&pkgs=freemixd_main.main&k=freemixd", "mode=script&pkgs=tools/e2e/quality.sh&blood=0.0.23"):
                    self.assertEqual(send(query), 200, query)
                for query in ("mode=script&pkgs=/etc/passwd", "mode=script&pkgs=tools/e2e/../x.sh", "mode=shell&pkgs=x", "mode=check&pkgs=&blood=latest", "mode=test&pkgs=pkgs/clock&k=a&late=1x", "mode=check&pkgs=&alone=61"):
                    self.assertEqual(send(query), 400, query)
                self.assertEqual(send("mode=check&pkgs=", "wrong"), 403)
                name = next(n for n, j in js.JOBS.items() if j["slot"] == "a")   # `run` is replaced, so the job stays as it was taken.
                threading.Timer(0.5, js.JOBS[name].update, (), dict(state="done")).start()
                request = urllib.request.Request("http://127.0.0.1:%d/stop?job=%s" % (server.server_port, name), data=b"", headers={"X-Fm-Key": "k" * 40})
                with urllib.request.urlopen(request, timeout=20) as answer:
                    self.assertEqual(js.json.load(answer), dict(stopped=[name], still=[]))
            finally:
                js.run = real
                server.shutdown()
                server.server_close()
        self.assertEqual(sorted(taken), ["build", "check", "script", "test", "test"])


class Compilers(unittest.TestCase):
    def test_the_choice_the_pin_and_a_version_that_is_not_there(self):
        with tempfile.TemporaryDirectory() as base:
            os.makedirs(os.path.join(base, "bin"))
            old_tools = js.TOOLCHAINS
            js.TOOLCHAINS, path, old = os.path.join(base, "t"), os.path.join(base, "bin", "blood"), js.ENV
            for v in ("v0.0.19", "v0.0.23"):
                os.makedirs(os.path.join(js.TOOLCHAINS, v))
            with open(path, "w") as file:   # Like the real one: the variable, else the pin.
                file.write("#!/bin/sh\necho \"blood ${BLOOD_TOOLCHAIN:-$(cat pin)} (#0)\"\n")
            os.chmod(path, 0o755)
            js.ENV = dict(old, PATH=os.path.join(base, "bin") + ":" + old["PATH"],
                          BLOOD_TOOLCHAIN="0.0.23", FM_JOB="parent")
            try:
                for pin, asked, want in (("0.0.19", "", "0.0.19"), ("0.0.23", "", "0.0.23"), ("0.0.19", "0.0.23", "0.0.23"), ("0.0.23", "0.0.19", "0.0.19")):
                    with open(os.path.join(base, "pin"), "w") as file:
                        file.write(pin)
                    version, env = js.compiler(asked, base, base)
                    self.assertNotIn("FM_JOB", env)
                    self.assertEqual((version, env["BLOOD_TOOLCHAIN"]), (want, want))
                with self.assertRaisesRegex(RuntimeError, "0.0.21 is not on this machine"):
                    js.compiler("0.0.21", base, base)
            finally:
                js.ENV = old
                js.TOOLCHAINS = old_tools


class Cache(unittest.TestCase):
    """A stand-in for `blood` that does what 0.0.23 did on 26 Dec 2026: `cache prune` takes packages first, `pkg fetch` finds damage and does not repair it."""

    def setUp(self):
        self.base = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.base)
        self.work, self.cache = os.path.join(self.base, "work"), os.path.join(self.base, "cache")
        self.pkgs, self.asked, self.reachable = os.path.join(self.cache, "v1", "pkgs"), [], True
        os.makedirs(self.work)
        os.makedirs(os.path.join(self.cache, "objs"))
        self.write(os.path.join(self.work, "package.lock"), "lock")
        old = js.sh, js.DEPS
        js.sh, js.DEPS = self.blood, os.path.join(self.base, "deps")
        self.addCleanup(lambda: vars(js).update(sh=old[0], DEPS=old[1]))

    def write(self, path, text):
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w") as file:
            file.write(text)

    def blood(self, cmd, cwd, timeout, env):
        if cmd[0] == "rm":
            shutil.rmtree(cmd[-1], ignore_errors=True)
            return 0, ""
        if cmd[0] == "cp":
            shutil.copytree(*cmd[-2:], symlinks=True)
            return 0, ""
        self.asked.append((cmd[1], env["BLOOD_CACHE_MAX_GB"]))
        if cmd[1] == "cache":
            shutil.rmtree(self.pkgs, ignore_errors=True)
            return 0, ""
        for name in ("a", "b"):
            path = os.path.join(self.pkgs, name, "file")
            if not os.path.isdir(os.path.dirname(path)):
                if not self.reachable:
                    return 1, "no network"
                self.write(path, "whole")
            if self.read(name) != "whole":
                return 1, "package hash mismatch"
        return 0, ""

    def read(self, name):
        try:
            with open(os.path.join(self.pkgs, name, "file")) as file:
                return file.read()
        except OSError:
            return None

    def ready(self):
        self.asked.clear()
        js.ready_cache(self.base, self.work, dict(BLOOD_CACHE_DIR=self.cache, BLOOD_CACHE_MAX_GB="off"))
        self.assertEqual([self.read("a"), self.read("b")], ["whole", "whole"])
        return [a[0] for a in self.asked]

    def test_a_prune_never_costs_a_job_its_packages(self):
        self.ready()
        self.reachable = False
        self.assertEqual(self.ready(), ["cache", "pkg"])
        self.assertEqual(self.asked, [("cache", js.CACHE_GB), ("pkg", "off")])

    def test_what_is_missing_or_damaged_is_fetched_again(self):
        for harm in (lambda: shutil.rmtree(self.pkgs), lambda: shutil.rmtree(self.pkgs + "/a"), lambda: os.remove(self.pkgs + "/a/file"), lambda: self.write(self.pkgs + "/b/file", "cut"),
                     lambda: shutil.rmtree(self.cache)):
            self.ready()
            harm()
            self.ready()

    def test_the_copy_in_the_image_needs_no_network(self):
        self.reachable = False
        with self.assertRaisesRegex(RuntimeError, r"tried twice\): no network"):
            self.ready()
        for name in ("a", "b"):
            self.write(os.path.join(js.DEPS, "of-an-older-lock-file", "pkgs", name, "file"), "whole")
        shutil.rmtree(self.pkgs, ignore_errors=True)
        self.ready()
        self.write(self.pkgs + "/a/file", "cut")
        self.ready()
        shutil.rmtree(js.DEPS + "/of-an-older-lock-file/pkgs/b")   # A package that is new in the lock file.
        shutil.rmtree(self.pkgs)
        self.reachable = True
        self.ready()


class Preparation(unittest.TestCase):
    """Stop at each command boundary. No child, real compiler, network or server."""

    def setUp(self):
        from unittest.mock import patch
        self.job, self.calls, self.stop_at = "8" * 32, [], ""
        root = self.enterContext(tempfile.TemporaryDirectory())
        self.base = os.path.join(root, "slot")
        self.log = os.path.join(self.base, "last-check.log")
        self.pkgs = os.path.join(self.base, "cache", "v1", "pkgs")
        os.makedirs(self.pkgs)
        os.makedirs(os.path.join(self.base, "cache", "objs"))
        os.makedirs(os.path.join(root, "v0.0.23"))
        self.enterContext(patch.multiple(js, ROOT=root, TOOLCHAINS=root, DEPS=root + "/deps",
                                         JOBS={}, WAKE={}, SLOTS={}, ADMISSION=Machine().gate, execute=self.execute))

    def execute(self, cmd, cwd, env, limit, job, *args, **kwargs):
        self.assertEqual((job, env["FM_JOB"]), (self.job, self.job))
        self.assertNotIn(job, js.WAKE)
        js.WAKE[job] = threading.Event()
        js.WAKE[job].set()   # The child exited. The following command must get its own event.
        at = cmd[1] if cmd[0] == "blood" else cmd[0]
        self.calls.append(at)
        if at == "sh":
            os.makedirs(os.path.join(cmd[-1], "blood"))
        elif at == "rm":
            shutil.rmtree(cmd[-1])
        elif at == "cache":
            self.assertFalse(os.path.exists(self.pkgs))
        if at == self.stop_at:
            js.halt(job, "on request")
            return 1, "interrupted"
        return 0, "blood 0.0.23 (#0)" if at == "--version" else "ok"

    def submit(self, stop_at):
        self.calls, self.stop_at = [], stop_at
        js.JOBS[self.job] = j = dict(state="unpacking", seconds=0)
        js.run(self.job, "slot", "check", ["pkgs/clock"], [], "", b"upload")
        self.assertEqual(j["state"], "done")
        self.assertEqual((js.WAKE, js.ADMISSION.preparing, js.ADMISSION.line, js.ADMISSION.running), ({}, {}, [], {}))
        self.assertFalse(js.halt(self.job, "too late"))
        if stop_at:
            self.assertEqual((j["code"], j["output"], j.get("stop")), (130, "[stopped: on request]", "on request"))
        else:
            self.assertEqual((j["code"], j["output"]), (0, "ok"))

    def test_slot_waiter_stops_without_owning_or_changing_the_slot(self):
        from concurrent.futures import ThreadPoolExecutor
        with open(self.log, "w") as f:
            f.write("active")
        lock = js.slot_lock("slot")
        with ThreadPoolExecutor(1) as pool, lock:
            waiter = pool.submit(self.submit, "slot")
            deadline = time.monotonic() + 2
            while js.JOBS.get(self.job, {}).get("state") != "queued" and time.monotonic() < deadline:
                time.sleep(0.01)
            self.assertTrue(js.halt(self.job, "on request"))
            waiter.result(timeout=2)
            self.assertTrue(lock.locked())
        with open(self.log) as f:
            self.assertEqual(f.read(), "active")
        self.assertEqual(self.calls, [])

    def test_each_preparation_command_stops_without_retry_or_a_stale_log(self):
        steps = ["sh", "rsync", "rm", "--version", "cache", "pkg"]
        for n, step in enumerate(steps):
            with self.subTest(step=step):
                shutil.rmtree(os.path.join(self.base, "fresh"), ignore_errors=True)
                with open(self.log, "w") as f:
                    f.write("old success")
                self.submit(step)
                self.assertEqual(self.calls, steps[:n + 1])
                self.assertFalse(os.path.exists(self.log))
                self.assertTrue(os.path.isdir(self.pkgs))
                self.assertFalse(js.slot_lock("slot").locked())
        self.submit("")
        self.assertEqual(self.calls, steps + ["check"])

    def test_stop_as_admission_returns_prevents_launch(self):
        wait = js.ADMISSION.wait

        def admit(job):
            wait(job)
            js.halt(job, "on request")

        js.ADMISSION.wait = admit
        self.submit("admitted")
        self.assertEqual(self.calls[-1], "pkg")

    def test_stop_accepted_during_release_wins_over_success(self):
        leave = js.ADMISSION.leave

        def release(job):
            js.halt(job, "on request")
            return leave(job)

        js.ADMISSION.leave = release
        self.submit("release")
        self.assertEqual(self.calls[-1], "check")


class Members(unittest.TestCase):
    def test_the_whole_tree_is_what_the_workspace_names(self):
        tree = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
        members = js.workspace(tree)
        self.assertLessEqual({"pkgs/engine", "apps/freemixd", "vendor/psychoscript"}, set(members))
        self.assertFalse([m for m in members if not js.MEMBER.match(m)])


class Alone(unittest.TestCase):
    def setUp(self):
        self.now = 0
        self.a = js.Admission(2, memory=lambda: (16000, 15000), used=dict, clock=lambda: self.now)

    def enter(self, name, alone=0, weight=1024):
        self.a.enter(name, weight, dict(slot=name, port=1, what="x", alone=alone))

    def test_it_waits_for_an_empty_machine_and_then_nothing_starts(self):
        self.enter("one")
        self.assertEqual(self.a.step(), ["one"])
        self.enter("mine", alone=20)
        self.enter("small")
        self.assertEqual(self.a.step(), [])   # The small job may not pass, or the exclusive one would never get the machine.
        self.a.leave("one")
        self.assertEqual(self.a.step(), ["mine"])
        self.assertEqual(self.a.step(), [])
        shown = self.a.show()
        self.assertEqual((shown["running_jobs"][0]["alone_minutes"], [j["slot"] for j in shown["queue"]]), (20, ["small"]))
        self.assertIn("mine holds the machine alone", shown["queue"][0]["why"])
        self.a.leave("mine")
        self.assertEqual(self.a.step(), ["small"])

    def test_it_does_not_pass_what_came_before(self):
        self.enter("one", weight=9000)
        self.a.step()
        self.enter("heavy", weight=9000)
        self.enter("mine", alone=20)
        self.a.step()
        self.a.leave("one")
        self.assertEqual(self.a.step(), ["heavy"])

    def test_nothing_is_unpacked_beside_it(self):
        self.a.prepare("early", slot="early", port=1, what="x")
        self.enter("mine", alone=20)
        self.assertEqual(self.a.step(), [])   # The early one is being unpacked.
        self.enter("early")
        self.a.leave("early")
        self.assertEqual(self.a.step(), ["mine"])
        order = []

        def come(name):
            self.a.prepare(name, slot=name, port=1, what="x")
            order.append(name)
            time.sleep(0.05)

        threads = []
        for name in ("b", "c"):
            threads.append(threading.Thread(target=come, args=(name,)))
            threads[-1].start()
            time.sleep(0.1)
        time.sleep(0.6)
        self.assertEqual((order, [j["slot"] for j in self.a.show()["queue"]]), ([], ["b", "c"]))
        self.a.leave("mine")
        for t in threads:
            t.join()
        self.assertEqual(order, ["b", "c"])

    def witness(self, look, count, **kwargs):
        w = js.Witness("a" * 32, look=look, count=count, clock=lambda: self.now, **kwargs)
        w.last = look()
        w.start(os.path.join(js.GROUPS, w.job))
        return w

    def process(self, name, job="", ticks=0, inside=True):
        return js.Process(name, job, inside, round(ticks * js.HZ), 1, 0, "S", name + " --flag")

    def test_the_witness_names_others_and_gives_scripts_a_word(self):
        mine, other = "a" * 32, "f" * 32
        js.JOBS[other] = dict(state="done", slot="b14-land", what="script x.sh")
        self.addCleanup(js.JOBS.pop, other)
        # CPU seconds after 100 s: machine, container, the job, taken away, all there were.
        for theirs, outside, want in ((0, 0, "ALONE=yes others=0.00"), (9, 5, "ALONE=yes others=0.09 outside=0.05"), (12, 0, "ALONE=no others=0.12"), (0, 60, "ALONE=no others=0.00 outside=0.60")):
            look = lambda: {1: self.process("chromium", mine, 3 * self.now), 7: self.process("pulseaudio", other, theirs * self.now / 100)}
            self.now = 0
            w = self.witness(look, lambda job: tuple(x * self.now / 100 for x in (300 + theirs + outside, 300 + theirs, 300, 16, 800)))
            for self.now in range(1, 101):
                w.sample()
            said = w.end()
            self.assertIn(want, said)
            self.assertIn("stolen=2.0%", said)
            self.assertNotIn("chromium", said)
            self.assertIn("b14-land: script x.sh, `pulseaudio --flag`, %.1f CPU s, there at the start" % theirs if theirs else "others: none", said)

    def test_a_short_load_does_not_hide_in_the_average(self):
        self.now = 0
        w = self.witness(lambda: {1: self.process("job", "a" * 32)},
                         lambda job: (min(self.now, 20) * 1.5, min(self.now, 20) * 1.5, 0, 0, 8 * self.now + 1))
        for self.now in range(1, 501):
            w.sample()
        self.assertIn("ALONE=no others=0.06 outside=0.00 worst10s=1.50", w.end())

    def test_a_script_reads_the_word_from_a_file(self):
        with tempfile.TemporaryDirectory() as base:
            w = self.witness(lambda: {1: self.process("job", "a" * 32)}, lambda job: (0, 0, 0, 0, 1), file=base + "/alone.txt")
            with open(w.file) as f:
                self.assertRegex(f.read(), "^ALONE=no inconclusive")
            w.sample()
            with open(w.file) as f:
                self.assertRegex(f.read(), "^ALONE=yes others=")

    def test_a_missing_counter_is_never_zero(self):
        with tempfile.TemporaryDirectory() as base:
            path = base + "/cpu.stat"
            with self.assertRaises(OSError):
                js.number_in(path, "usage_usec")
            for text in ("user_usec 0", "usage_usec", "usage_usec ?", "usage_usec -1"):
                with open(path, "w") as f:
                    f.write(text)
                with self.assertRaises(ValueError):
                    js.number_in(path, "usage_usec")
        for missing in (0, 1, 2):
            def count(job):
                if self.now == missing:
                    raise OSError("lost counter")
                return (0, 0, 0, 0, 1)
            self.now = 0
            w = self.witness(lambda: {1: self.process("job", "a" * 32)}, count)
            for self.now in range(1, 4):
                w.sample()
            self.assertIn("ALONE=no inconclusive", w.end())

    def test_unverified_or_escaped_job_is_inconclusive(self):
        count = lambda job: (0, 0, 0, 0, 1)
        self.assertIn("ALONE=no inconclusive", self.witness(dict, count).end())
        look = lambda: {1: self.process("job", "a" * 32, inside=self.now != 1)}
        self.assertIn("ALONE=no inconclusive", self.witness(look, count, script="tools/e2e/browser_memory.sh").end())
        w = self.witness(look, count)
        w.sample()
        self.now = 1
        w.sample()
        self.now = 2
        self.assertIn("ALONE=no inconclusive", w.end())
        w = js.Witness("a" * 32, look=look, count=count)
        w.last = look()
        w.start("")
        self.assertIn("ALONE=no inconclusive", w.end())

    def test_failed_launch_leaves_no_watcher_and_never_reuses_a_slot_verdict(self):
        from unittest.mock import patch
        job = "a" * 32
        watchers, initial = [], []

        def unpack(cmd, *args, **kwargs):
            if "zstd" in " ".join(cmd):
                os.makedirs(os.path.join(root, "s", "fresh", "blood"), exist_ok=True)
            return 0, ""

        def first(w, ended):
            w.last = {}
            w.look = dict
            w.count = lambda job: (0, 0, 0, 0, 1)
            watchers.append(w)
            return "start"

        def launch(cmd, work, env, limit, job, ready, last):
            ready(os.path.join(js.GROUPS, job))
            with open(env["FM_ALONE_FILE"]) as f:
                initial.append((f.name, f.read()))
            raise OSError("Popen failed")

        def cleanup(which):
            self.assertFalse(which(job))
            self.assertFalse(which("foreign"))
            self.assertFalse(which("active"))
            self.assertTrue(which("finished"))
            return []

        with tempfile.TemporaryDirectory() as root, patch.multiple(
            js, ROOT=root, JOBS={job: {}, "active": {"state": "running"}, "finished": {"state": "done"}},
            ADMISSION=self.a, sh=unpack, compiler=lambda *a, **kw: ("x", {}),
            ready_cache=lambda *a, **kw: None, clear=cleanup, execute=launch,
        ), patch.object(js.Witness, "first", first), patch.object(js, "check_stop", lambda job: None, create=True):
            os.mkdir(os.path.join(root, "s"))
            with open(os.path.join(root, "s", "alone.txt"), "w") as f:
                f.write("ALONE=yes")
            js.run(job, "s", "script", ["x.sh"], [], "", b"", alone=1)
            self.assertIn("Popen failed", js.JOBS[job]["output"])
            self.assertIn(job, initial[0][0])
            self.assertTrue(initial[0][1].startswith("ALONE=no inconclusive"))
            self.assertFalse(watchers[0].thread.is_alive())

    def test_a_job_that_waits_can_be_stopped(self):
        halted = {}
        a = js.Admission(2, memory=lambda: (16000, 15000), used=dict, halted=lambda job: halted.get(job, ""))
        a.enter("mine", 1024, dict(slot="mine", port=1, what="x", alone=20))
        a.step()
        halted["late"] = "on request"
        with self.assertRaises(js.Stopped):
            a.prepare("late", slot="late", port=1, what="x")
        with self.assertRaises(js.Stopped):
            a.wait("late")


class Ends(unittest.TestCase):
    def go(self, script, limit=20, name="b" * 32):
        js.WAKE.pop(name, None)
        self.addCleanup(js.WAKE.pop, name, None)
        begin = time.time()
        code, out = js.execute(["sh", "-c", script], "/", dict(os.environ, FM_JOB=name), limit, name)
        return code, out, time.time() - begin

    @unittest.skipUnless(os.path.isdir("/proc/self"), "Linux job server needs /proc")
    def test_a_command_ends_by_itself_by_the_clock_or_on_request(self):
        self.assertEqual(self.go("echo a; exit 3")[:2], (3, "a\n"))
        code, out, _ = self.go("echo a; sleep 30", limit=1)
        self.assertEqual((code, out), (124, "a\n\n[timeout]"))
        name = "c" * 32
        js.JOBS[name] = dict(state="running", slot="s", what="x")
        self.addCleanup(js.JOBS.pop, name)
        threading.Timer(0.5, js.halt, (name, "on request")).start()
        code, out, seconds = self.go("echo a; sleep 30", name=name)
        self.assertEqual((code, out), (130, "a\n\n[stopped: on request]"))
        self.assertLess(seconds, 10)

    def test_a_job_that_nobody_asks_for_is_stopped(self):
        for name, asked in (("d" * 32, time.time() - js.ABANDONED - 1), ("e" * 32, time.time() - 10)):
            js.JOBS[name] = dict(state="queued", slot="s", what="x", asked=asked)
            self.addCleanup(js.JOBS.pop, name)
            self.addCleanup(js.WAKE.pop, name, None)
        js.halt_abandoned()
        self.assertIn("its client is gone", js.halted("d" * 32))
        self.assertEqual(js.halted("e" * 32), "")

    @unittest.skipUnless(os.path.isdir("/proc/self"), "needs /proc")
    def test_nothing_is_left_of_a_job(self):
        clean = os.path.isdir(js.GROUPS) or os.access("/sys/fs/cgroup/cgroup.procs", os.W_OK)   # Without control groups a clean environment hides an orphan.
        code, out, seconds = self.go("setsid sleep 61 & %s sleep 62 & sleep 0.3; echo done" % ("env -i setsid" if clean else "setsid"))
        self.assertEqual((code, out), (0, "done\n"))
        self.assertLess(seconds, 15)   # They held its output open.
        self.assertFalse([p for p in js.processes().values() if p.command in ("sleep 61", "sleep 62")])
        self.assertFalse(os.path.isdir(os.path.join(js.GROUPS, "b" * 32)))


class Cleanup(unittest.TestCase):
    job = "a" * 32
    child = js.Process("child", job, False, 0, 5, 0, "S", "cmd", 101)

    def setUp(self):
        from unittest import mock
        self.mock = mock
        self.addCleanup(js.WAKE.pop, self.job, None)
        self.patch(js, "QUARANTINE", "")
        self.patch(js.os, "kill", side_effect=AssertionError("numeric PID"))
        self.patch(js.os, "killpg", side_effect=AssertionError("numeric PGID"))
        self.spawn = self.patch(js.subprocess, "Popen")
        self.send = self.patch(js.signal, "pidfd_send_signal", create=True)
        self.acquire = self.patch(js.os, "pidfd_open", create=True, return_value=77)
        self.patch(js.os, "close")

    def patch(self, obj, attr, *args, **kwargs):
        patch = self.mock.patch.object(obj, attr, *args, **kwargs)
        self.addCleanup(patch.stop)
        return patch.start()

    def test_duplicate_or_partial_bind_never_sweeps(self):
        import builtins
        import fcntl
        self.patch(js, "keys", return_value=[b"key"])
        self.patch(builtins, "open", self.mock.mock_open())
        lock = self.patch(fcntl, "flock", side_effect=BlockingIOError)
        bind = self.patch(js.http.server, "ThreadingHTTPServer")
        sweep = self.patch(js, "clear")
        with self.assertRaises(BlockingIOError):
            js.serve(["3"])
        bind.assert_not_called()
        lock.side_effect = None
        first = self.mock.MagicMock()
        bind.side_effect = [first, OSError("busy")]
        with self.assertRaisesRegex(OSError, "busy"):
            js.serve(["1", "2"])
        first.__exit__.assert_called_once()
        sweep.assert_not_called()

    def test_only_a_pinned_process_still_owned_by_this_job_is_signalled(self):
        lookup = self.patch(js, "process")
        for p in (None, self.child._replace(started=102), self.child._replace(job="b" * 32)):
            lookup.return_value = p
            js.terminate(42, self.child)
        self.acquire.side_effect = PermissionError
        lookup.return_value = self.child
        js.terminate(42, self.child)
        self.send.assert_not_called()
        self.acquire.side_effect = None
        js.terminate(42, self.child)
        self.send.assert_called_once_with(77, js.signal.SIGKILL)
        self.assertEqual(js.os.close.call_count, 4)

    def test_a_reparented_child_is_not_killed_by_stale_ancestry(self):
        child = self.child._replace(job="")
        parent = self.child._replace(started=99, parent=1)
        self.patch(js, "process", side_effect=[child, parent, child._replace(parent=1)])
        js.terminate(42, self.child)
        self.send.assert_not_called()

    def test_a_group_is_killed_and_checked_again_even_without_visible_processes(self):
        import builtins
        self.patch(js, "processes", return_value={})
        self.patch(js.os, "listdir", side_effect=[[self.job, "b" * 32], []])
        self.patch(js.os, "walk", return_value=[("nested", [], []), ("parent", [], [])])
        remove = self.patch(js.os, "rmdir")
        file = self.patch(builtins, "open", self.mock.mock_open())
        js.clear(lambda j: j == self.job)
        file.assert_called_once_with(os.path.join(js.GROUPS, self.job, "cgroup.kill"), "w")
        file().write.assert_called_once_with("1")
        self.assertEqual(remove.call_args_list, [self.mock.call("nested"), self.mock.call("parent")])
        self.assertEqual(js.os.listdir.call_count, 2)

    def test_survivors_fail_cleanup_and_block_later_commands(self):
        self.patch(js, "processes", side_effect=[{42: self.child}, {42: self.child._replace(job="", parent=1)}])
        self.patch(js.os, "listdir", return_value=[])
        self.patch(js.time, "monotonic", side_effect=[0, 0, 11])
        self.acquire.side_effect = OSError
        with self.assertRaisesRegex(js.CleanupError, "remaining PIDs.*42"):
            js.clear(lambda j: True)
        with self.assertRaisesRegex(js.CleanupError, "quarantined"):
            js.execute(["x"], "/", {}, 1, self.job)
        self.spawn.assert_not_called()

    def test_callbacks_and_spawn_errors_cannot_bypass_cleanup(self):
        self.patch(js.os.path, "isdir", return_value=True)
        self.patch(js, "open_group", return_value="/group")
        sweep = self.patch(js, "clear")
        fail = self.mock.Mock(side_effect=ValueError("sample"))
        with self.assertRaisesRegex(ValueError, "sample"):
            js.execute(["x"], "/", {}, 1, self.job, ready=fail)
        self.spawn.assert_not_called()
        self.spawn.side_effect = OSError
        with self.assertRaises(OSError):
            js.execute(["x"], "/", {}, 1, self.job)
        self.spawn.side_effect = None
        p = self.spawn.return_value
        p.stdout.read1.return_value = b""
        p.returncode = 0
        with self.assertRaisesRegex(ValueError, "sample"):
            js.execute(["x"], "/", {}, 1, self.job, last=fail)
        self.assertEqual(sweep.call_count, 3)
        for call in sweep.call_args_list:
            self.assertTrue(call.args[0](self.job))
            self.assertFalse(call.args[0]("other"))
        p.stdout.close.assert_called_once()

    def test_a_stop_during_setup_cleans_the_group_without_spawning(self):
        self.patch(js.os.path, "isdir", return_value=True)
        self.patch(js, "open_group", return_value="/group")
        sweep = self.patch(js, "clear")
        self.patch(js, "halted", return_value="on request")
        with self.assertRaises(js.Stopped):
            js.execute(["x"], "/", {}, 1, self.job)
        sweep.assert_called_once()
        self.spawn.assert_not_called()

    def test_failure_to_remove_a_group_is_an_infrastructure_failure(self):
        self.patch(js, "processes", return_value={})
        self.patch(js.os, "listdir", return_value=[self.job])
        self.patch(js.time, "monotonic", side_effect=[0, 11])
        with self.assertRaisesRegex(js.CleanupError, self.job):
            js.clear(lambda j: True)
        self.assertTrue(js.QUARANTINE)


class Keys(unittest.TestCase):
    def test_a_key_is_withdrawn_without_a_restart_and_an_empty_file_lets_nobody_in(self):
        with tempfile.NamedTemporaryFile("w+") as file:
            js.KEYS_FILE = file.name
            for text, want in (("a" * 40 + "\n" + "b" * 40, 2), ("b" * 40 + "\n", 1), ("\n", 0), ("short\n", 0), ("", 0)):
                file.seek(0)
                file.truncate()
                file.write(text)
                file.flush()
                self.assertEqual(len(js.keys()), want)
        self.assertEqual(js.keys(), [])   # The file is gone.


if __name__ == "__main__":
    unittest.main()
