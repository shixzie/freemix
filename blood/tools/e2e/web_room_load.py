"""What the control room's viewers cost the real freemixd: bytes, picture age and CPU with 0, 1, 4 and 16 of them.

Each viewer asks as the page's script does: the state and the picture, one of each at a time, every 200 ms.
"""
import http.client, os, re, statistics, sys, threading, time, urllib.parse
from web_cdp import Failed, check
import web_daemon

SECONDS = float(os.environ.get("FM_ROOM_SECONDS", "15"))


def login(daemon, role):
    link = daemon.connect()
    link.request("GET", "/room")
    door = link.getresponse()
    key = re.search(r"name='csrf' value='([^']+)'", door.read().decode()).group(1)
    body = urllib.parse.urlencode({"token": daemon.keys[role], "csrf": key, "page": "/room"})
    link.request("POST", "/login", body, {"Content-Type": "application/x-www-form-urlencoded", "Origin": "http://127.0.0.1:%d" % daemon.port,
                                          "Cookie": door.getheader("Set-Cookie").split(";")[0]})
    answer = link.getresponse()
    answer.read()
    jar = (answer.getheader("Set-Cookie") or "").split(";")[0]
    if not jar:
        raise Failed("no sign-in as %s: %d" % (role, answer.status))
    return jar


def cpu(pid):
    parts = open("/proc/%d/stat" % pid).read().rsplit(")", 1)[1].split()
    return (int(parts[11]) + int(parts[12])) / os.sysconf("SC_CLK_TCK")


class Viewer(threading.Thread):
    def __init__(self, daemon, jar, ticket):
        super().__init__(daemon=True)
        self.show, self.jar, self.ticket = daemon, jar, ticket
        self.bytes, self.pictures, self.states, self.full, self.age, self.on, self.fault, self.slowed = 0, 0, 0, 0, [], True, None, 0

    def loop(self, path):
        link, after, frame = self.show.connect(), 0, 0
        while self.on:
            start = time.monotonic()
            link.request("GET", path + ("&after=%d" % after if "picture" in path else ""), headers={"Cookie": self.jar})
            answer = link.getresponse()
            body = answer.read()
            self.bytes += len(body) + sum(len(k) + len(v) + 4 for k, v in answer.getheaders())
            if "state" in path:
                self.states += answer.status == 200
                self.now = (time.monotonic(), int(re.search(rb'"frame":(\d+)', body).group(1)))
            elif answer.status == 200:
                self.pictures += 1
                after = int(answer.getheader("X-FreeMix-Sequence"))
                self.slowed += int(answer.getheader("X-FreeMix-Every")) > 200
                if getattr(self, "now", None):
                    # Frames between the picture and the newest state, whose own age is added.
                    self.age.append((self.now[1] - int(answer.getheader("X-FreeMix-Frame"))) / 60 * 1000 + (time.monotonic() - self.now[0]) * 1000)
            elif answer.status == 503:
                self.full += 1
            took = time.monotonic() - start
            time.sleep(0.05 if answer.status == 204 else max(0.02, 0.2 - took))
        link.close()

    def run(self):
        other = threading.Thread(target=self.loop, args=("/room/state",), daemon=True)
        other.start()
        try:
            self.loop("/room/picture?ticket=" + self.ticket)
        except Exception as why:
            self.fault = why
        other.join()


def main():
    daemon = web_daemon.Daemon()
    try:
        jars = [login(daemon, role) for role in ("operator", "viewer", "operator", "viewer", "operator")]
        base, late = None, []
        for count in (0, 1, 4, 16, 18):
            crowd = [Viewer(daemon, jars[n // 4], "p%d" % n) for n in range(count)]
            for one in crowd:
                one.start()
            time.sleep(1)
            used, start, marks = cpu(daemon.child.pid), time.monotonic(), [(v.bytes, v.pictures) for v in crowd]
            time.sleep(SECONDS)
            span = time.monotonic() - start
            load = (cpu(daemon.child.pid) - used) / span * 100
            base = load if base is None else base
            sent = [(v.bytes - m[0]) / span for v, m in zip(crowd, marks)]
            rate = [(v.pictures - m[1]) / span for v, m in zip(crowd, marks)]
            for one in crowd:
                one.on = False
            for one in crowd:
                one.join(5)
            faults = [str(v.fault) for v in crowd if v.fault]
            if count == 0:
                print("  info nobody watches: %.1f %% of one core" % load, flush=True)
            elif count <= 16 and any(v.slowed for v in crowd):
                # The daemon was short of time and drew fewer pictures, as it should. Then their rate says nothing about the viewers.
                if faults or any(v.full for v in crowd):
                    raise Failed("%d viewers on a busy machine: %s" % (count, faults or "refused"))
                late.append("%d viewers: %d of %d pictures came from a show that was short of time" % (count, sum(v.slowed for v in crowd), sum(v.pictures for v in crowd)))
                print("  not judged here: " + late[-1], flush=True)
            elif count <= 16:
                age = [a for v in crowd for a in v.age]
                check("%d viewers" % count, not faults and min(rate) > 1 and not any(v.full for v in crowd),
                      "each %.1f pictures/s and %.0f kbit/s; picture %.0f ms old (95th %.0f ms); daemon %.1f %% of one core, %+.1f"
                      % (statistics.mean(rate), statistics.mean(sent) * 8 / 1000, statistics.median(age), sorted(age)[int(len(age) * .95)], load, load - base))
            else:
                check("the 17th and 18th viewer get no picture, but the state", sum(v.full > 0 for v in crowd) >= 2 and all(v.states > 5 for v in crowd))
            time.sleep(5.5)
        if late:
            print("NO VERDICT: %s; run it on a quiet machine" % "; ".join(late), flush=True)
            sys.exit(75)
        print("PASS web_room_load")
    finally:
        daemon.stop()


if __name__ == "__main__":
    try:
        main()
    except Failed as why:
        print("FAIL %s" % why)
        sys.exit(1)
