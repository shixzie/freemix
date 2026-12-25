"""python3 -P tools/ci/test_jobserver.py, from blood/. The admission rules, with a clock and a memory of its own; needs no machine."""
import importlib.util
import os
import tempfile
import threading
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
                for query in ("mode=check&pkgs=", "mode=test&pkgs=pkgs/clock", "mode=build&pkgs=freemixd_main.main&k=freemixd", "mode=script&pkgs=tools/e2e/quality.sh&blood=0.0.23"):
                    self.assertEqual(send(query), 200, query)
                for query in ("mode=script&pkgs=/etc/passwd", "mode=script&pkgs=tools/e2e/../x.sh", "mode=shell&pkgs=x", "mode=check&pkgs=&blood=latest"):
                    self.assertEqual(send(query), 400, query)
                self.assertEqual(send("mode=check&pkgs=", "wrong"), 403)
            finally:
                js.run = real
                server.shutdown()
                server.server_close()
        self.assertEqual(sorted(taken), ["build", "check", "script", "test"])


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
        self.assertNotEqual(js.store("x", "0.0.19"), js.store("x", "0.0.23"))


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
