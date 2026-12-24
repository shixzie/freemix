"""The cases of replay_speed.sh."""
import collections, json, os, socket, sys, time, urllib.request

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

LAUNCHES = 12
DECK, CAM = 120, 101
SPEEDS = ((100, 1, 1), (50, 2, 1), (200, 1, 2))  # percent, times each picture is shown, step between pictures


class Daemon(rx.Daemon):
    def launch(self):
        if "--record-program" not in self.args:
            path = self.bundle + "/project.json"
            whole = json.load(open(path))
            p = whole["project"]
            row = json.loads(json.dumps(next(i for i in p["inputs"] if i["id"]["value"] == 1)))
            strip = json.loads(json.dumps(next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)))
            row.update(id={"value": DECK}, name="Replay A", kind="Replay")
            strip["input"] = {"value": DECK}
            p["inputs"].append(row)
            p["input_audio_strips"].append(strip)
            p["replay"].update(sources=[{"value": CAM}], retention_seconds=120)
            json.dump(whole, open(path, "w"))
            self.tcp, = rx.ports(1)
            self.args += ["--vmix-listen", f"127.0.0.1:{self.tcp}", "--vmix-tcp-role", "operator", "--record-program", f"{self.dir}/rec/program.mp4", "--record-on-start"]
        super().launch()

    def switch(self, what, **body):
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/switch/{what}", json.dumps(dict(body, idempotency_key=f"speed-{what}")).encode(),
                                     {"Authorization": f"Bearer {rx.OPERATOR}", "Content-Type": "application/json"})
        urllib.request.urlopen(ask, timeout=10).read()


    def fast(self, times):
        """Faster than 100 % is a shuttle, which this line asks for as a control surface does."""
        with socket.create_connection(("127.0.0.1", self.tcp), 10) as line:
            line.sendall(f"FUNCTION ReplayFastForward Channel=A&Value={times}\r\n".encode())
            end, got = time.time() + 10, b""
            while b"FUNCTION" not in got and time.time() < end:
                got += line.recv(4096)
        rx.check(f"the deck runs {times} times as fast", b"FUNCTION OK" in got, got) if b"FUNCTION OK" not in got else None


def trim(shown, first, last):
    """Before and after playing a deck holds its first and last picture for any time."""
    a, b = 0, len(shown)
    while a + first < b and shown[a + first] == shown[0]:
        a += 1
    while b - last > a and shown[b - last - 1] == shown[-1]:
        b -= 1
    return shown[a:b]


def judge(shown, live, times, step):
    """Places at which a play differs from what the camera's file says, as (picture, times shown)."""
    begin = live.index(shown[0])
    want = [n for n in live[begin::step] for _ in range(times)]
    # What the deck stops on may lie between two steps.
    got = trim(shown, times, 1)
    while got and got[-1] == shown[-1]:
        got.pop()
    want = want[:len(got)]
    had, due = collections.Counter(got), collections.Counter(want)
    return len(got), [(n, had[n], due[n]) for n in sorted(set(had) | set(due)) if had[n] != due[n]], got == want


def one(turn):
    d = Daemon(f"speed{turn}")
    try:
        time.sleep(1.5)
        end = time.time() + 40
        while d.cli("replay", "capture-last", 5).returncode != 0:
            if time.time() > end:
                print(d.last.stderr[-300:], open(d.log).read()[-1500:])
                raise SystemExit("no event could be captured")
            time.sleep(0.5)
        event = d.status()["events"][0]["id"]
        d.do("replay", "cue", DECK, event, "--angle", CAM)
        d.switch("preview", input=DECK)
        d.switch("cut")
        for percent, times, step in SPEEDS:
            d.do("replay", "cue", DECK, event, "--angle", CAM)
            time.sleep(0.4)
            d.do("replay", "play", DECK, "--speed", percent) if percent <= 100 else d.fast(percent // 100)
            time.sleep(5 * 100 / percent + 0.7)
        rx.check(f"{turn}: the daemon ends in order", d.stop() == 0)
        m = d.session()
    finally:
        if d.p.poll() is None:
            d.p.kill()
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): f"{d.dir}/rec/{f['file']}" for f in m["files"]}
    live = [n[1] for n in rx.file_numbers(files[CAM]) if n]
    program = [n[1] for n in rx.file_numbers(files["Program"]) if n and n[0] == CAM]
    plays, begin = [], 0
    for i in range(1, len(program) + 1):
        if i == len(program) or program[i] < program[i - 1]:
            if program[i - 1] > program[begin]:
                plays.append(program[begin:i])
            begin = i
    if not rx.check(f"{turn}: Program has all three plays", len(plays) == len(SPEEDS), f"{[len(p) for p in plays]}"):
        return
    for shown, (percent, times, step) in zip(plays, SPEEDS):
        count, odd, same = judge(shown, live, times, step)
        rx.check(f"{turn}: at {percent} % every picture is shown as often as it should", same and count > 60 * times // step,
                 f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")


def main():
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    try:
        time.sleep(3)
        for turn in range(1, LAUNCHES + 1):
            one(turn)
    finally:
        for c in cams:
            c.stop()
        mtx.kill()
    if rx.FAILED:
        print(f"{len(rx.FAILED)} failed")
        raise SystemExit(1)


main()
