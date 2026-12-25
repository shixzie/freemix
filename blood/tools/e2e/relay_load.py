"""relay_load.sh's measurement, on the show, the statistics and the judgement of perf_show.py."""
import json, os, re, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import perf_show as perf

HERE = os.path.dirname(os.path.abspath(__file__))
COUNTS = [int(n) for n in os.environ.get("RELAY_NODES", "0 1 4 8").split()]
KEY = "av:video:uid:Scene-1"
# The CPUs that the daemon is not on; all of them on a machine that has no more.
REST = "%d-%d" % (perf.CPUS if os.cpu_count() > perf.CPUS else 0, os.cpu_count() - 1)


def run(*words):
    return subprocess.run(words, check=True, capture_output=True, text=True).stdout.strip()


def shape(count):
    def change(show):
        if not count:
            return
        show.relay_port, show.studio = perf.ports(1)[0], show.dir + "/studio"
        run(perf.BIN + "/freemixd", "relay", "code", "--dir", show.studio)
        with open(show.dir + "/relay.json", "w") as f:
            json.dump({"version": 1, "listen": "127.0.0.1", "port": show.relay_port, "sealed": show.studio}, f)
        os.chmod(show.dir + "/relay.json", 0o600)
        show.options += ["--capture-relay", show.dir + "/relay.json"]
        for i in range(count):
            show.add(100 + i, "Node %d" % i, {"Device": {"stable_key": "relay:node%d:%s" % (i, KEY), "capture": {
                "width": 1920, "height": 1080, "frame_rate": {"num": 30, "den": 1}, "pixel_format": "Rgba8", "scan": "Progressive",
                "audio_device": None, "loss_slate": True}}})
            show.options += ["--allow-capture", str(100 + i)]
    return change


def rows(show):
    status = show.api("/api/media/status") or {}
    return (status.get("relay") or {}).get("inputs", [])


def node(show, i, port):
    """A paired node that sends its camera to this port."""
    helper = HERE + "/relay_camera.py"
    # Once: a node refuses a helper that is touched while it runs.
    if not os.access(helper, os.X_OK):
        os.chmod(helper, 0o755)
    keys, code = "%s/keys%d" % (show.dir, i), run(perf.BIN + "/freemixd", "relay", "code", "--dir", show.studio)
    if not os.path.exists(keys):
        own = run(perf.BIN + "/freemix-capture-node", "relay-code", "--key-dir", keys)
        run(perf.BIN + "/freemixd", "relay", "approve", "--dir", show.studio, "--node-id", "node%d" % i, "--code", own, "--sources", "camera")
    log = open("%s/node%d.log" % (show.dir, i), "a")
    return subprocess.Popen(["taskset", "-c", REST, perf.BIN + "/freemix-capture-node", "relay", "--studio", "127.0.0.1:%d" % port, "--studio-code", code,
                             "--key-dir", keys, "--node-id", "node%d" % i, "--camera-helper", helper, "--camera", KEY, "--pictures", "compressed"],
                            stdin=subprocess.DEVNULL, stdout=log, stderr=log)


def ready(count):
    def start(show):
        if not count:
            return
        for i in range(count):
            child = node(show, i, show.relay_port)
            show.helpers.append(lambda c=child: (c.terminate(), c.wait(20)))
        end = time.time() + 40
        while time.time() < end and sum(r["live"] and r["pictures"] > 30 for r in rows(show)) < count:
            time.sleep(0.3)
        got = rows(show)
        if sum(r["live"] and r["pictures"] > 30 for r in got) < count:
            feeds = [{k: f.get(k) for k in ("input", "state", "fault", "generation", "reconnects")} for f in (show.api("/api/media/status") or {}).get("inputs", []) if f.get("input", 0) >= 100]
            raise RuntimeError("not every node plays: %s | %s" % ("; ".join("%(input)d live=%(live)s opens=%(opens)d pictures=%(pictures)d refused=%(refused)s node=%(node)s" % r for r in got), feeds))
        time.sleep(8)  # to the full rate
    return start


def during(show, stop):
    show.seen, show.first, show.began = {}, {r["input"]: r for r in rows(show)}, time.time()
    while not stop.is_set():
        for r in rows(show):
            show.seen.setdefault(r["input"], []).append(r)
        stop.wait(0.25)
    show.took = time.time() - show.began


def after(count):
    def tell(show):
        nodes = []
        for number, seen in sorted(show.seen.items()):
            late = sorted(r["latency_us"] or 0 for r in seen)
            a, b = show.first[number], seen[-1]
            nodes.append({"node": number - 100, "fps": (b["pictures"] - a["pictures"]) / show.took, "coding": b["coding"], "p50": late[len(late) // 2] / 1000,
                          "worst": late[-1] / 1000, "passed_over": b["late_pictures"] - a["late_pictures"], "lost": b["lost_pictures"] - a["lost_pictures"],
                          "mbit": (b["picture_bytes"] - a["picture_bytes"]) * 8e-6 / show.took})
        show.extra["nodes"] = nodes
    return tell


def main():
    bad = 0
    print("%d processors for the daemon and its encoders, %d for the nodes" % (perf.CPUS, os.cpu_count() - perf.CPUS))
    for count in COUNTS:
        scene = {"name": "relay%d" % count, "row": "IN-012", "shape": shape(count), "ready": ready(count)}
        if count:
            scene.update(during=during, after=after(count))
        r = perf.measure(scene, "1080p30")
        nodes, why = r.get("nodes", []), list(r["why"])
        if "p99" not in r or "repeats" not in r:
            raise SystemExit("%d nodes were not measured: %s" % (count, "; ".join(why)[:900]))
        print("%d nodes: frame work p50 %.1f ms, p99 %.1f, worst %.1f of %.1f; %d late, %d skipped of %d; show thread %.2f cores, daemon %.2f; recording %d repeats" % (
            count, r["p50"], r["p99"], r["max"], r["budget"], r["late"], r["skipped"], r["frames"], r["show_thread"], r["daemon_cores"], r["repeats"]))
        for n in nodes:
            print("  node %(node)d: %(fps).1f pictures/s %(coding)s, %(mbit).0f Mbit/s, capture to decoded p50 %(p50).1f ms, worst %(worst).1f; %(passed_over)d passed over, %(lost)d left out by the node" % n)
            if n["fps"] < 27 or "Vmx" not in str(n["coding"]):
                why.append("node %d: %.1f pictures/s %s" % (n["node"], n["fps"], n["coding"]))
        if len(nodes) != count:
            why.append("%d of %d nodes" % (len(nodes), count))
        for e in r["errors"]:
            why.append(e.replace("\n", " ")[:300])
        print(("FAIL %d nodes: " % count + "; ".join(why)) if why else "PASS %d nodes" % count, flush=True)
        bad += bool(why)
    return bad


if __name__ == "__main__":
    sys.exit(3 if main() else 0)
