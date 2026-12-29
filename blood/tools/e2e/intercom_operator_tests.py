"""The `Operator` of intercom_daemon.py against a stand-in for the daemon's talk desk, with its limit for sound: 60 posts a
second, 24 at once. No daemon, no sound, no browser: python3 -B tools/e2e/intercom_operator_tests.py, from blood/."""
import json, os, socket, tempfile, threading, time, types, unittest

os.environ.setdefault("FM_BIN", "/nonexistent")
os.environ.setdefault("FM_WORK", tempfile.gettempdir())
from intercom_daemon import Operator


class Desk:
    """`silent`: seconds for which it answers nothing, from the next request on. `refuse`: it refuses the next post."""
    def __init__(self):
        self.listener = socket.create_server(("127.0.0.1", 0))
        self.control, self.keys = self.listener.getsockname()[1], {"OPERATOR": "x"}
        self.silent, self.refuse, self.posts, self.beats = 0, False, [], 0
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        self.s, _ = self.listener.accept()
        try:
            with self.s, self.s.makefile("rb") as lines:
                self.answer(lines)
        except (OSError, ValueError):
            pass

    def close(self):
        self.listener.close()
        try:
            self.s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass

    def send(self, row):
        self.s.sendall((json.dumps({"Server": {"0": row}}) + "\n").encode())

    def answer(self, lines):
        lines.readline()
        room, last, key = 24.0, time.monotonic(), 1
        self.send({"Heartbeat": {"0": {"server": {}, "sequence": 1}}})
        for text in lines:
            if self.silent:
                wait, self.silent = self.silent, 0
                time.sleep(wait)
            message = json.loads(text)["Client"]["0"]
            self.beats += "HeartbeatAcknowledgement" in message
            if "Talkback" not in message:
                continue
            request = message["Talkback"]["0"]
            action = request["action"]
            now = time.monotonic()
            room, last = min(24, room + (now - last) * 60), now
            if "Exchange" in action:
                pcm = action["Exchange"]["sound"]["pcm"]
                self.posts.append((time.time(), action["Exchange"]["sound"]["first_frame"], pcm.strip("A") != ""))
                if room < 1 or self.refuse:
                    answer = {"Refused": {"0": "Busy"}}
                else:
                    room -= 1
                    answer = {"Sound": {"0": {"dropped": None}}}
            else:
                key += "TalkChannel" in action
                answer = {"Status": {"0": {"run": 1, "lease": {"run": 1, "epoch": 1}, "key": key}}}
            self.send({"Talkback": {"0": {"request_id": request["request_id"], "answer": answer}}})


class Client(unittest.TestCase):
    def begin(self):
        desk = Desk()
        o = Operator(desk)
        self.addCleanup(lambda: (setattr(o, "on", False), o.join(3), o.s.close(), desk.close()))
        o.start()
        time.sleep(0.5)
        o.talk(1, True)
        return desk, o

    def word(self, desk, o):
        """Says a word. Returns the moment it was asked for."""
        asked = time.time()
        o.first, o.level = None, 0.25
        return asked

    def causes(self, o):
        return [sum(cause == c for _, cause in o.left_out) for c in (o.DAEMON, o.SCRIPT)]

    def loud(self, desk, since):
        return next(t for t, _, loud in desk.posts if loud and t >= since)

    def test_an_undisturbed_client_sends_everything_in_order(self):
        desk, o = self.begin()
        asked = self.word(desk, o)
        time.sleep(1)
        self.assertIsNone(o.why)
        self.assertEqual(desk.beats, 1)
        self.assertGreater(len(desk.posts), 60)
        frames = [f for _, f, _ in desk.posts]
        self.assertEqual(frames, sorted(set(frames)))
        self.assertEqual(o.missing(), sum(b - a > 960 for a, b in zip(frames, frames[1:])) and o.missing())
        self.assertLess(abs(o.first - asked), 0.05)

    def test_a_word_that_waits_for_the_daemon_is_measured_from_the_microphone(self):
        for silent in (0.6, 1.0):
            desk, o = self.begin()
            desk.silent = silent
            time.sleep(0.03)
            asked = self.word(desk, o)
            time.sleep(silent + 0.6)
            late = self.loud(desk, asked) - o.first
            self.assertLess(abs(o.first - asked), 0.05, "the word began when it was asked for")
            self.assertGreater(late, silent - 0.15)
            self.assertIsNone(o.why, "no burst that is refused, and no fault below two seconds")
            by_daemon, by_script = self.causes(o)
            self.assertGreater(by_daemon, 5)
            self.assertLess(by_script, by_daemon)
            self.assertIn("%d left out because the daemon did not answer" % by_daemon, o.lateness())

    def test_a_daemon_that_answers_no_more_is_a_fault(self):
        desk, o = self.begin()
        desk.silent = 30
        began = time.monotonic()
        o.join(5)
        self.assertFalse(o.is_alive())
        self.assertRegex(o.why or "", "no answer to sound for 2")
        self.assertLess(time.monotonic() - began, 3)

    def test_a_stall_of_the_script_is_named_as_such(self):
        def stalls(o, seconds):
            say, done = o.say, []

            def slow(message):
                if not done:
                    done.append(1)
                    time.sleep(seconds)
                say(message)
            o.say = slow
        for stall in (0.6, 3):
            desk, o = self.begin()
            stalls(o, stall)
            asked = self.word(desk, o)
            time.sleep(stall + 0.6)
            self.assertLess(abs(o.first - asked), 0.05)
            self.assertIsNone(o.why)
            by_daemon, by_script = self.causes(o)
            self.assertGreater(by_script, stall * 50 - 20)
            self.assertLessEqual(by_daemon, 2)
            self.assertEqual(o.missing(time.time()), 0)

    def test_a_refusal_ends_it(self):
        desk, o = self.begin()
        desk.refuse = True
        o.join(3)
        self.assertFalse(o.is_alive())
        self.assertIn("Busy", o.why)

    def test_a_session_that_breaks_is_a_fault(self):
        desk, o = self.begin()
        desk.s.shutdown(socket.SHUT_RDWR)
        o.join(3)
        self.assertFalse(o.is_alive())
        self.assertIsNotNone(o.why)

    def test_an_ordinary_end_is_none(self):
        rows = []

        def one():
            desk = Desk()
            o = Operator(types.SimpleNamespace(control=desk.control, keys=desk.keys))
            o.start()
            time.sleep(0.2 + len(rows) % 10 * 0.004)
            o.on = False
            o.join(3)
            time.sleep(0.6)
            rows.append(o.why)
            o.s.close()
            desk.close()
        for _ in range(20):
            some = [threading.Thread(target=one) for _ in range(10)]
            [t.start() for t in some]
            [t.join() for t in some]
        self.assertEqual(rows, [None] * 200)


if __name__ == "__main__":
    unittest.main(verbosity=2)
