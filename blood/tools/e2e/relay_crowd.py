"""relay_crowd.sh's story."""
import os, shutil, socket, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import perf_show as perf
import relay_load as load

LIMIT = 6.0  # seconds; a node tries again after at most a few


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


def main():
    show = perf.Show({"name": "crowd", "row": "IN-012", "shape": load.shape(1)}, "1080p30")
    stop, count, child, took = threading.Event(), [0], None, {}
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
        print("  %d connections from the other address" % count[0])
    finally:
        stop.set()
        if child:
            child.terminate()
            child.wait(20)
        show.stop()
    return all(t is not None and t < LIMIT for t in took.values()) and count[0] > 1000


if __name__ == "__main__":
    sys.exit(0 if main() else 3)
