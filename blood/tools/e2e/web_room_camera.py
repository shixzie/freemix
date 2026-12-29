"""Camera presets of the control room, recalled in a real browser from the real freemixd.

The camera is a model: it speaks VISCA over UDP and writes down what arrives. No real camera takes part.
"""
import re, socket, threading, time
import web_daemon
from web_cdp import check, story, wait


class Camera:
    def __init__(self):
        self.wire = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.wire.bind(("127.0.0.1", 0))
        self.port, self.recalls, self.other, self.deaf = self.wire.getsockname()[1], [], [], False
        # Longer than the page takes to hear of it, so that every move is seen there.
        self.moving = 1.2
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            packet, peer = self.wire.recvfrom(256)
            kind, body, serial = packet[:2], packet[8:], packet[4:8]
            if self.deaf:
                continue

            # The end of a move is told later, with the number of its own packet.
            def say(payload, code=b"\x01\x11", serial=serial, peer=peer):
                self.wire.sendto(code + len(payload).to_bytes(2, "big") + serial + payload, peer)

            if kind == b"\x02\x00":
                say(b"\x01", b"\x02\x01")
            elif body[1:2] == b"\x09":
                answer = {b"\x06\x12": bytes(8), b"\x04\x47": bytes(4), b"\x04\x00": b"\x02"}.get(body[2:4])
                if answer is None:
                    self.other.append(body.hex())
                say(b"\x90\x50" + (answer if answer is not None else b"\x02") + b"\xff")
            else:
                say(b"\x90\x41\xff")
                wait_for = 0
                if body[1:5] == b"\x01\x04\x3f\x02":
                    self.recalls.append(body[5])
                    wait_for = self.moving
                threading.Timer(wait_for, say, (b"\x90\x51\xff",)).start()


def run(browser, held):
    camera = Camera()
    probe = web_daemon.Daemon(media=["--native-media", "--ptz", "2=127.0.0.1:%d,presets=4" % camera.port])
    held.append(probe.stop)

    def enter(role):
        page = browser.page(browser.context(), 1366, 900)
        probe.enter(page, probe.url + "/room?lang=en", role)
        page.open(probe.url + "/room?lang=en")
        wait("the control room is live", 10, lambda: page.safe("!!document.querySelector('#room[data-link=live]')"))
        return page

    line = "document.querySelector('[data-camera=\"2\"]')"
    page = enter("operator")
    wait("the camera is ready", 15, lambda: page.safe("%s.querySelector('.now').textContent" % line) == "Ready")
    count = page.run("%s.querySelectorAll('[data-op=recall]').length" % line)
    check("the camera shows its four presets", count == 4, count)
    for n in range(count):
        before = len(camera.recalls)
        wait("ready again", 10, lambda: page.run("%s.querySelector('.now').textContent" % line) == "Ready")
        page.run("%s.querySelectorAll('[data-op=recall]')[%d].click()" % (line, n))
        wait("the camera gets the recall", 5, lambda: len(camera.recalls) > before, step=0.01)
        # A press names the last move that the page knows of, and does nothing if there was another since.
        wait("the page shows the move", 5, lambda: page.run("%s.querySelector('.now').textContent" % line) == "Moving to preset %d" % n, step=0.02)
    time.sleep(1)
    check("every press reaches the camera once, with its own preset", len(camera.recalls) == 4 and camera.recalls == sorted(set(camera.recalls)), camera.recalls)

    viewer = enter("viewer")
    before = list(camera.recalls)
    wait("the viewer sees the camera", 10, lambda: viewer.safe("!!%s" % line))
    viewer.run("(b=>b&&b.click())(%s.querySelector('[data-op=recall]'))" % line)
    said = viewer.run("new Promise(r=>setTimeout(()=>r(document.getElementById('say').textContent),700))")
    check("a viewer moves nothing, and reads why", camera.recalls == before and "role" in said, said)

    camera.deaf = True
    page.run("%s.querySelector('[data-op=recall]').click()" % line)
    _, took = wait("the page says that the camera is gone", 10, lambda: page.run("%s.querySelector('.now').textContent" % line) == "Not connected")
    check("a camera that falls silent is shown as not connected", True, "after %.1f s" % took)
    camera.deaf = False
    wait("the camera is back", 30, lambda: page.run("%s.querySelector('.now').textContent" % line) == "Ready")
    check("no recall is repeated when the camera answers again", camera.recalls == before, camera.recalls)
    check("the model knew every question of the desk", not camera.other, sorted(set(camera.other)))
    return "a model of a camera over UDP"


story(run)
