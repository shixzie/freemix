"""What the control room and an agent say about streams on the real freemixd: why one failed and what to do about it, which
service a target belongs to, since when its numbers are published, and where the target differs from them.

The targets at YouTube's and Vimeo's addresses are never started, so nobody outside this machine is contacted.
"""
import json, os, subprocess
import web_daemon
from web_cdp import WORK, check, free_port, story, wait

KEY = "key-" + os.urandom(8).hex()


def target(n, name, endpoint, kbps, protocol="Rtmp"):
    return {"id": n, "name": name, "protocol": protocol, "endpoint": endpoint, "backup_endpoint": None, "key": KEY, "output": {"value": 1}, "startup": "Stopped", "running": False,
            "video_bitrate_kbps": kbps, "reconnect_delay_ms": 200, "reconnect_attempts": 1, "srt_latency_ms": None, "srt_passphrase": None}


class Show(web_daemon.Daemon):
    def __init__(self):
        bundle = os.path.join(WORK, "daemon.freemix")
        subprocess.run([os.path.join(web_daemon.BIN, "freemix-cli"), "new", bundle, "--name", "Streams"], check=True, stdout=subprocess.DEVNULL, env=dict(os.environ, HOME=WORK))
        with open(bundle + "/project.json") as f:
            whole = json.load(f)
        p = whole["project"]
        p["settings"]["frame_rate"] = {"num": 30, "den": 1}
        p["settings"]["video"].update(dims={"width": 1280, "height": 720}, rate={"num": 30, "den": 1})
        p["stream_targets"] = [target(1, "Channel", "rtmps://a.rtmps.youtube.com:443/live2", 1000, "Rtmps"), target(2, "Nobody", "rtmp://127.0.0.1:%d/live" % free_port(), 2500),
                               target(3, "Film", "rtmp://rtmp-global.cloud.vimeo.com:1935/live", 2500)]
        with open(bundle + "/project.json", "w") as f:
            json.dump(whole, f)
        super().__init__(media=["--native-media", "--allow-stream", "1", "--allow-stream", "2", "--allow-stream", "3"])

    def make_title(self): pass


def run(browser, held):
    show = Show()
    held.append(show.stop)
    page = browser.page(browser.context(), 1366, 900)
    show.enter(page, show.url + "/room?lang=en", "operator")

    def line(n): return page.safe("(document.querySelector('[data-out=stream-%d] .todo')||{}).textContent" % n) or ""

    def reads(what, n, want):
        got, _ = wait(what, 25, lambda: (lambda s: s if want in s else None)(line(n)), step=0.1)
        check(what, True, got)

    show.api("POST", "/api/stream/start", {"target": 2})
    for lang, cause, day, doubt, differs in (
            ("en", "Nothing listens at this address and port.", "YouTube, as published 20", ", unverified", "This stream differs"),
            ("es", "Nadie escucha en esa dirección y puerto.", "YouTube, según lo publicado el 20", ", sin verificar", "Esta transmisión difiere")):
        page.open(show.url + "/room?lang=" + lang)
        reads("%s: a refused stream says what to do" % lang, 2, cause)
        reads("%s: YouTube's stream carries the day its numbers were read" % lang, 1, day)
        check("%s: and that it differs" % lang, differs in line(1), line(1))
        reads("%s: Vimeo's numbers are marked" % lang, 3, doubt)
    said = [json.dumps(show.agent("outputs.get", {})), json.dumps(show.agent("streams.services", {}))]
    rows = {r["target"]: r for r in json.loads(said[0])["streams"]}
    check("an agent reads the reason and what to do", rows["2"]["failure"].startswith("connection_refused") and rows["2"]["advice"].startswith("Nothing listens"), rows["2"]["advice"])
    check("and the service with its day", rows["1"]["service"].startswith("YouTube, as published 20") and rows["3"]["service"].endswith("unverified") and not rows["2"].get("service"), rows["3"]["service"])
    services = {s["id"]: s for s in json.loads(said[1])["services"]}
    check("five services, two of them unverified", len(services) == 5 and sorted(k for k, s in services.items() if s["unverified"]) == ["kick", "vimeo"], ", ".join(services))
    first, other = show.agent("streams.compare", {"target": "1"}), show.agent("streams.compare", {"target": "2"})
    said += [json.dumps(first), json.dumps(other)]
    check("compare names what differs", first["service"]["id"] == "youtube" and first["keeps"] is False and "too_slow" in [d["what"] for d in first["differs"]], [d["about"] for d in first["differs"]])
    check("and knows no service at another server", other["reported"] and other["service"] is None and other["keeps"] is None)
    check("no key and no address reaches an agent or the page", not any(w in s for s in said + [page.run("document.documentElement.outerHTML")] for w in (KEY, "rtmp-global.cloud", "a.rtmps.youtube.com:443/live2/" )))


if __name__ == "__main__":
    story(run)
