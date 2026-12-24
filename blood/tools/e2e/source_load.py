"""source_load.sh's measurement, on the show, the statistics and the judgement of perf_show.py."""
import os, subprocess, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import perf_media as media
import perf_show as perf
import relay_load as relay
from url_lib import Sender, server

COUNTS = [int(n) for n in os.environ.get("SOURCE_COUNTS", "1 4 8").split()]
KINDS = os.environ.get("SOURCE_KINDS", "rtsp").split()
RATE = os.environ.get("SOURCE_RATE", "1080p30")
FADES = os.environ.get("SOURCE_FADES") == "1"
NODES = int(os.environ.get("SOURCE_NODES", "0"))
ROWS = ["input.ticks_without_picture", "input.pictures_waiting", "input.picture_bytes"]
MTX = """
logLevel: warn
rtspTransports: [tcp]
rtspAddress: 127.0.0.1:8554
rtmp: no
hls: no
srt: no
webrtc: no
moq: no
paths:
  all_others:
"""


def kind(i):
    return KINDS[i % len(KINDS)]


def shape(count):
    def change(show):
        show.srt = perf.ports(count)
        for i in range(count):
            number, name = 200 + i, "%s %d" % (kind(i).upper(), i)
            uri = show.numbered("live%d" % i, 40 + i)
            if kind(i) == "file":
                show.movie(number, uri)
                continue
            net = {"url": "rtsp://127.0.0.1:8554/live%d" % i, "transport": "RtspTcp"} if kind(i) == "rtsp" else {"url": "srt://127.0.0.1:%d" % show.srt[i], "mode": "Listener"}
            show.add(number, name, {"NetworkStream": {"config": dict(net, reconnect_attempts=1000, reconnect_delay_ms=500, timeout_ms=5000)}})
            show.options += ["--allow-network-input", str(number)] if kind(i) == "rtsp" else ["--srt-input", "%d=listener:127.0.0.1:%d" % (number, show.srt[i])]
            to = ["-f", "rtsp", "-rtsp_transport", "tcp", net["url"]] if kind(i) == "rtsp" else ["-f", "mpegts", "srt://127.0.0.1:%d?mode=caller&latency=200000&connect_timeout=5000" % show.srt[i]]
            path = "%s/media/%s" % (perf.ROOT, uri[len("asset://"):])
            show.senders = getattr(show, "senders", []) + [["taskset", "-c", relay.REST, "ffmpeg", "-nostdin", "-v", "error", "-re", "-stream_loop", "-1", "-i", path, "-c", "copy"] + to]
        show.p["main_mix"] = {"desired_program": {"value": 200}, "desired_preview": {"value": 201 if count > 1 else 10}}
        relay.shape(NODES)(show)
    return change


def counters(show):
    """What the daemon says about each input: {input: {metric: value}}"""
    out = {}
    for r in (show.ask("stats.get") or {}).get("rows", []):
        if r["metric"] in ROWS:
            out.setdefault(int(r["subject"]), {})[r["metric"]] = r.get("value") or 0
    return out


def ready(count):
    def start(show):
        log = open(show.dir + "/senders.log", "w")
        for words in getattr(show, "senders", []):
            sender = Sender(words, log)
            show.helpers.append(sender.stop)
        wanted = {200 + i for i in range(count)}
        end, playing = time.time() + 60, set()
        while time.time() < end and playing != wanted:
            time.sleep(0.5)
            playing = {f["input"] for f in (show.api("/api/media/status") or {}).get("inputs", []) if f.get("input") in wanted and str(f.get("state")).lower() in ("playing", "live")}
        if playing != wanted:
            raise RuntimeError("only %s play: %s" % (sorted(playing), [{k: f.get(k) for k in ("input", "state", "fault")} for f in (show.api("/api/media/status") or {}).get("inputs", [])]))
        relay.ready(NODES)(show)
        time.sleep(12)  # past the first bursts
        show.before = counters(show)
    return start


def during(show, stop):
    other = 1
    if NODES:
        threading.Thread(target=relay.during, args=(show, stop), daemon=True).start()
    while not stop.wait(0.2):
        if FADES:
            show.act("switch", "switcher.preview", input=str(200 + other))
            show.act("switch", "switcher.transition", effect="fade", frames=45)
            other = 1 - other
            stop.wait(1.0)
    show.behind = counters(show)


def after(count):
    def tell(show):
        rows = []
        for i in range(count):
            a, b = show.before.get(200 + i, {}), show.behind.get(200 + i, {})
            rows.append({"input": 200 + i, "kind": kind(i), "without": b.get(ROWS[0], 0) - a.get(ROWS[0], 0), "waiting": b.get(ROWS[1]), "mib": (b.get(ROWS[2]) or 0) / 2**20})
        show.extra["sources"] = rows
        if NODES:
            time.sleep(1)
            relay.after(NODES)(show)
    return tell


def main():
    child = server(perf.ROOT, MTX)
    subprocess.run(["taskset", "-a", "-p", "-c", relay.REST, str(child.pid)], stdout=subprocess.DEVNULL)
    bad = 0
    print("%s, %s%s%s; %d processors for the daemon and its FFmpeg, %d for the senders" % (RATE, " ".join(KINDS), ", fades without a pause" if FADES else "", ", %d capture nodes" % NODES if NODES else "", perf.CPUS, os.cpu_count() - perf.CPUS))
    try:
        for count in COUNTS:
            r = perf.measure({"name": "sources%d" % count, "row": "IN-006", "shape": shape(count), "ready": ready(count), "during": during, "after": after(count)}, RATE)
            why = list(r["why"])
            if "p99" not in r or "repeats" not in r:
                raise SystemExit("%d sources were not measured: %s" % (count, "; ".join(why)[:1500]))
            print("%d sources: frame work p50 %.1f ms, p99 %.1f, worst %.1f of %.1f; %d late, %d skipped of %d; show thread %.2f cores, daemon %.2f, FFmpeg %.2f, %.0f MiB; recording %d repeats, %d missing" % (
                count, r["p50"], r["p99"], r["max"], r["budget"], r["late"], r["skipped"], r["frames"], r["show_thread"], r["daemon_cores"], r["ffmpeg_cores"], r["rss"], r["repeats"], r["missing"]))
            print("  ticks without a picture: %s" % ", ".join("%(input)d %(kind)s %(without)d" % s for s in r["sources"]))
            print("  waiting pictures and memory: %s" % ", ".join("%s, %.0f MiB" % (s["waiting"], s["mib"]) for s in r["sources"]))
            for n in r.get("nodes", []):
                print("  node %(node)d: %(fps).1f pictures/s %(coding)s, capture to decoded p50 %(p50).1f ms, worst %(worst).1f; %(passed_over)d passed over, %(lost)d left out by the node" % n)
                if n["fps"] < 27:
                    why.append("node %d: %.1f pictures/s" % (n["node"], n["fps"]))
            lost = sum(s["without"] for s in r["sources"])
            if lost:
                why.append("%d ticks without a picture" % lost)
            why += [e.replace("\n", " ")[:300] for e in r["errors"]]
            print(("FAIL %d sources: " % count + "; ".join(why)) if why else "PASS %d sources" % count, flush=True)
            bad += bool(why)
    finally:
        child.kill()
        child.wait()
    return bad


if __name__ == "__main__":
    sys.exit(3 if main() else 0)
