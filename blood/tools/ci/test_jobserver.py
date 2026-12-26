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
            finally:
                js.run = real
                server.shutdown()
                server.server_close()
        self.assertEqual(sorted(taken), ["build", "check", "script", "test", "test"])


class Compilers(unittest.TestCase):
    def test_the_choice_the_pin_and_a_version_that_is_not_there(self):
        with tempfile.TemporaryDirectory() as base:
            os.makedirs(os.path.join(base, "bin"))
            js.TOOLCHAINS, path, old = os.path.join(base, "t"), os.path.join(base, "bin", "blood"), js.ENV
            for v in ("v0.0.19", "v0.0.23"):
                os.makedirs(os.path.join(js.TOOLCHAINS, v))
            with open(path, "w") as file:   # Like the real one: the variable, else the pin.
                file.write("#!/bin/sh\necho \"blood ${BLOOD_TOOLCHAIN:-$(cat pin)} (#0)\"\n")
            os.chmod(path, 0o755)
            js.ENV = dict(old, PATH=os.path.join(base, "bin") + ":" + old["PATH"])
            try:
                for pin, asked, want in (("0.0.19", "", "0.0.19"), ("0.0.23", "", "0.0.23"), ("0.0.19", "0.0.23", "0.0.23"), ("0.0.23", "0.0.19", "0.0.19")):
                    with open(os.path.join(base, "pin"), "w") as file:
                        file.write(pin)
                    version, env = js.compiler(asked, base, base)
                    self.assertEqual((version, env["BLOOD_TOOLCHAIN"]), (want, want))
                with self.assertRaisesRegex(RuntimeError, "0.0.21 is not on this machine"):
                    js.compiler("0.0.21", base, base)
            finally:
                js.ENV = old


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

    def test_the_witness_tells_of_others(self):
        for others, want in (({}, "no other job ran; no other process"), ({7: ("ffmpeg", "f" * 32, 900)}, "PROCESSES OF 1 OTHER JOBS RAN; other processes: ffmpeg 9.0 CPU s"),
                             ({8: ("du", "", 300)}, "no other job ran; other processes: du 3.0 CPU s")):
            w = js.Witness("a" * 32, look=lambda: {1: ("mine", "a" * 32, 5000), **others}, ticks=lambda: (0, 0, 1, 0))
            w.last, w.begin, w.thread = {}, (0, 0, 0, 0), threading.Thread(target=int)
            w.thread.start()
            self.assertIn(want, w.end(10))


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
