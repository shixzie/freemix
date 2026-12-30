"""relay_crowd.sh's story."""
import os, shutil, socket, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import perf_show as perf
import relay_load as load

LIMIT = 6.0  # seconds; a node tries again after at most a few
LONG = float(os.environ.get("FM_CROWD_SECONDS", "180"))
# Of 30 pictures a second, over the whole flood. A stall of a second in three minutes is still inside it.
RATE = 28.0
# In the middle of all looks: three pictures at 30 a second. An operator sees a speaker's lips part from the sound by then.
# Not seen by a run yet.
LATE_MS = 100


def first_words(show):
    """What a node says first, taken from a real one."""
    door = socket.create_server(("127.0.0.1", 0))
    door.settimeout(20)
    child = load.node(show, 0, door.getsockname()[1])
    try:
        near, _ = door.accept()
        near.settimeout(5)
        data = near.recv(4096)
        while len(data) < 5 or len(data) < int.from_bytes(data[3:5], "big") + 5:
            data += near.recv(4096)
        near.close()
    finally:
        child.terminate()
        child.wait(20)
        door.close()
    return data


def crowd(port, words, stop, count):
    """Thirty connections at a time, each asking and then saying nothing more."""
    while not stop.is_set():
        held = []
        for _ in range(30):
            try:
                s = socket.create_connection(("127.0.0.1", port), 2, source_address=("127.0.0.2", 0))
                s.sendall(words)
                held.append(s)
                count[0] += 1
            except OSError:
                pass
        stop.wait(0.25)
        for s in held:
            s.close()


def wait_live(show, live, limit):
    began = time.time()
    while time.time() < began + limit:
        got = load.rows(show)
        if got and got[0]["live"] == live:
            return time.time() - began
        time.sleep(0.05)
    return None


def told(show):
    """What an operator reads of the node's input: the HTTP status and the command line."""
    for _ in range(50):
        row = next((i for i in (show.api("/api/status") or {}).get("inputs", []) if i["id"] == 100), {})
        words = next((w for w in (show.remote("input", "list", quiet=True) or "").split("\n") if w.startswith("input id=100 ")), "")
        if row.get("link") and " node_delay_ms=" in words and " round_trip_ms=" in words:
            print("  the input's row: %s, and `input list` says it too" % row["link"])
            return True
        time.sleep(0.2)
    print("  the input's row does not tell the delay: %s | %s" % (row, words))
    return False


def long_flood(show, count):
    """A node that is on air all the time, and one new connection of it at the end."""
    child = load.node(show, 0, show.relay_port)
    try:
        if wait_live(show, True, 25) is None:
            print("  the node of the long flood did not get in")
            return False
        time.sleep(3)
        first, knocks, began = load.rows(show)[0], count[0], time.time()
        late, away, untold = [], 0, 0
        while time.time() < began + LONG:
            time.sleep(1)
            row = (load.rows(show) or [{}])[0]
            away += not row.get("live")
            if row.get("latency_us") is None:
                untold += 1
            else:
                late.append(row["latency_us"] / 1000)
        took, last = time.time() - began, load.rows(show)[0]
        # A new stream begins to count again, which gives a rate below zero or far too low.
        rate = (last["pictures"] - first["pictures"]) / took
        late = sorted(late) or [float("inf")]
        print("  a flood of %.0f s, %d connections: %.1f pictures a second, %d lost, away in %d looks, without a latency in %d, opened %d times more, latency %.0f ms in the middle and %.0f ms at worst, round trip %.1f ms"
              % (took, count[0] - knocks, rate, last["lost_pictures"] - first["lost_pictures"], away, untold, last["opens"] - first["opens"],
                 late[len(late) // 2], late[-1], (last["round_trip_us"] or 0) / 1000), flush=True)
    finally:
        child.terminate()
        child.wait(20)
    wait_live(show, False, 10)
    child = load.node(show, 0, show.relay_port)
    try:
        again = wait_live(show, True, 25)
    finally:
        child.terminate()
        child.wait(20)
    print("  after it: %s" % ("live after %.1f s" % again if again else "not live within 25 s"), flush=True)
    return rate >= RATE and not away and not untold and late[len(late) // 2] <= LATE_MS and last["opens"] == first["opens"] and again is not None and again < LIMIT and count[0] - knocks > 20 * LONG


def main():
    show = perf.Show({"name": "crowd", "row": "IN-012", "shape": load.shape(1)}, "1080p30")
    stop, count, child, took, steady = threading.Event(), [0], None, {}, True
    # A daemon from before does not tell the delay, and is only compared.
    now = os.path.basename(os.path.normpath(sys.argv[1])) == "freemixd"
    try:
        words = first_words(show)
        show.start()
        for name, flood in [("alone", False), ("in a flood, first time", True)] + [("in a flood, again, %d" % n, True) for n in range(1, 10)]:
            if flood and not count[0]:
                threading.Thread(target=crowd, args=(show.relay_port, words, stop, count), daemon=True).start()
                time.sleep(2)
            child = load.node(show, 0, show.relay_port)
            took[name] = wait_live(show, True, 25)
            print("  %s: %s" % (name, "live after %.1f s" % took[name] if took[name] else "not live within 25 s"), flush=True)
            time.sleep(1.5 if flood else 0)
            if now and not flood and took[name]:
                steady = told(show)
            child.terminate()
            child.wait(20)
            child = None
            if flood and took[name] is None and len(took) >= 3:
                break
            wait_live(show, False, 10)
            if not flood:
                # A studio that has not yet seen this node: it forgets known addresses only with a new start.
                if show.stop() != 0:
                    raise RuntimeError("the daemon did not end cleanly")
                shutil.rmtree(show.dir + "/hls", ignore_errors=True)
                show.start()
        if now and all(took.values()):
            steady = long_flood(show, count) and steady
        print("  %d connections from the other address" % count[0])
    finally:
        stop.set()
        if child:
            child.terminate()
            child.wait(20)
        show.stop()
    return steady and all(t is not None and t < LIMIT for t in took.values()) and count[0] > 1000


if __name__ == "__main__":
    sys.exit(0 if main() else 3)
