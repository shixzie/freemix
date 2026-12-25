"""What a real browser guest is sent, published over OMT: Program's picture and
sound without the guest's own voice. The daemon is started before the guest
exists, and its OMT source outlives them."""
import json, ssl, sys, time, urllib.request

sys.path.insert(0, "tools/e2e")
import omt_show as omt
import rtc_lib as rtc

WORK = omt.WORK
held = []
GUESTS = range(1, 9)  # the lobby numbers its guests; not always from 1


def ask(studio, path, body=None):
    q = urllib.request.Request("https://127.0.0.1:%d%s" % (studio.web, path), headers={"Authorization": "Bearer " + studio.keys["OPERATOR"], "Content-Type": "application/json"})
    if body is not None:
        q.data = json.dumps(dict(body, idempotency_key="omt-guest-%f" % time.time())).encode()
    with urllib.request.urlopen(q, timeout=10, context=ssl.create_default_context(cafile=studio.ca)) as r:
        return json.loads(r.read() or b"{}")


def output(studio, guest):
    rows = (ask(studio, "/api/media/status").get("omt") or {}).get("outputs", [])
    return next((row for row in rows if row["source"] == "guest-%d" % guest), {})


def watch(guest, seconds):
    return omt.Peer("watch", "omt://127.0.0.1:%d" % (6500 + guest), "seconds=%d" % seconds).report()


def loud(report):
    """Amplitude of the loudest channel, of 1000."""
    return max([int(t.split(":")[1]) for t in report.get("tones", "0:0").split(",")] or [0])


def story():
    ana, bo = [("%s/%s.y4m" % (WORK, n), "%s/%s.wav" % (WORK, n)) for n in ("ana", "bo")]
    for paths, left, right, tone in ((ana, "red", "blue", 400), (bo, "lime", "magenta", 1100)):
        rtc.camera(paths[0], left, right)
        rtc.voice(paths[1], tone)
    studio = rtc.Studio("guest", [5, 6], extra=sum((["--omt-output", "guest-%d=127.0.0.1:%d" % (n, 6500 + n)] for n in GUESTS), ["--omt-guests", "127.0.0.1:6520"]))
    held.append(studio.stop)
    omt.check("without a guest the source waits", omt.until(lambda: all(output(studio, n).get("fault") == "no_guest" for n in GUESTS), 5), output(studio, 1))
    studio.cli("guest", "open", role="ADMIN")
    first = rtc.Chromium("ana", studio.ca, *ana)
    held.append(first.close)
    a = rtc.Guest(studio, first, "Ana")
    a.enter(5)
    print("  Ana is guest %d" % a.id, flush=True)
    rtc.wait("Ana is over WebRTC", 15, lambda: a.look()["state"] == "connected", 0.2)
    ask(studio, "/api/switch/preview", {"input": 5})
    ask(studio, "/api/switch/cut", {})
    rtc.wait("Ana is on Program", 10, lambda: studio.program() == 5, 0.2)
    time.sleep(2)
    alone = watch(a.id, 8)
    size = alone.get("shape", "")
    omt.check("the reference receives the guest's return picture", omt.number(alone, "pictures") > 150 and size.endswith("@25/1") and alone["codec"] == "BGRA", omt.brief(alone) or alone)
    omt.check("the guest's own voice is not in it", omt.number(alone, "blocks") > 100 and alone.get("rate") == "48000" and loud(alone) <= 3, "loudest %d of 1000" % loud(alone))
    camera = omt.Peer("watch", "omt://127.0.0.1:6520", "seconds=6").report()
    omt.check("the guest's own camera and voice are a source without naming it", omt.number(camera, "pictures") > 100 and loud(camera) >= 30, "loudest %d of 1000 | %s" % (loud(camera), omt.brief(camera) or camera))
    second = rtc.Chromium("bo", studio.ca, *bo)
    held.append(second.close)
    b = rtc.Guest(studio, second, "Bo")
    b.enter(6)
    rtc.wait("Bo is over WebRTC", 15, lambda: b.look()["state"] == "connected", 0.2)
    time.sleep(2)
    both = watch(a.id, 8)
    omt.check("another guest's voice is", loud(both) >= 30, "loudest %d of 1000 | %s" % (loud(both), omt.brief(both)))
    row = output(studio, a.id)
    omt.check("the daemon reports no fault", row.get("fault") is None and row.get("sent", 0) > 300, row)
    studio.cli("guest", "remove", a.id)
    omt.check("the source outlives its guest", omt.until(lambda: output(studio, a.id).get("fault") == "no_guest", 15), output(studio, a.id))


try:
    story()
except rtc.Failed as e:
    omt.check("the guest's story", False, e)
finally:
    for one in reversed(held):
        try:
            one()
        except Exception as e:
            omt.check("cleaning up", False, e)
omt.finish()
