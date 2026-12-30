"""The cases of omt_daemon.sh. Each starts daemons and peers of its own."""
import os, struct, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
from omt_show import *

CLOSE = 4  # of 255: the reference itself comes to 2


def picture_ok(name, r, shape, codec="BGRA", flags="None", lost=3, tones=None, channels=2):
    n = number(r, "pictures")
    good = r.get("shape") == shape and r["codec"] == codec and r.get("flags") == flags and n > 60 and number(r, "worst") <= CLOSE
    good = good and number(r, "missed") <= lost and number(r, "backwards") == 0 and r.get("rate") == "48000" and r.get("channels") == str(channels)
    if tones:
        good = good and all(re.match(want + "$", got) for want, got in zip(tones, r["tones"].split(",")))
    return check(name, good, brief(r))


def recorded(path, w, h, num, den, settle=0):
    """(frames, numbers missing, repeats, ms of each beep after its flash) of a file with
    the sender's pattern. Numbers count from `settle` seconds on."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-f", "rawvideo", "-pix_fmt", "gray",
                          "-vf", "scale=in_range=limited:out_range=full", "-fps_mode", "passthrough", "-"], capture_output=True).stdout
    sound = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:a:0", "-f", "f32le", "-ac", "1", "-ar", "48000", "-"], capture_output=True).stdout
    size, last, missing, repeats, flashes, lit, stamped = w * h, None, 0, 0, [], False, 0
    for n in range(len(raw) // size):
        row = raw[n * size + 16 * w:n * size + 17 * w]
        bits = [row[(b * 2 + 1) * w // 64] for b in range(32)]
        if all(v < 60 or v > 195 for v in bits):
            value = int("".join("1" if v > 128 else "0" for v in bits[:16]), 2)
            stamped += 1
            if last is not None and n * den >= settle * num:
                step = (value - last) & 0xffff
                repeats += step == 0
                missing += max(0, step - 1) if step < 0x8000 else 1000
            last = value
        on = raw[n * size + h * 3 // 8 * w + w // 2] > 128
        if on and not lit:
            flashes.append(n * 1000 * den / num)
        lit = on
    beeps, quiet = [], 48000
    for i, (v,) in enumerate(struct.iter_unpack("<f", sound)):
        if abs(v) > 0.1:
            if quiet > 4800:
                beeps.append(i / 48)
            quiet = 0
        else:
            quiet += 1
    apart = [b - min(flashes, key=lambda f: abs(f - b)) for b in beeps] if flashes else []
    return len(raw) // size, stamped, missing, repeats, sorted(a for a in apart if abs(a) < 500)


def to_bus_a(project):
    for strip in project["input_audio_strips"]:
        if strip["input"]["value"] == 3:
            strip["state"]["sends"]["aux"][0].update(enabled=True, tap="PreFader")


def case_show():
    """One show: a source to Program, a file and four published sources."""
    path = bundle("show%d" % Daemon.count, 1280, 720, 30, 1, {3: network()}, program=1, preview=2, change=to_bus_a)
    source = Peer("play", "Studio", "seconds=70", "flash=2")
    port = source.port()
    words = ["--omt-input", "3=127.0.0.1:%d" % port, "--record-program", WORK + "/take%d.mp4" % Daemon.count,
             "--record-iso", "3=%s/iso%d.mp4" % (WORK, Daemon.count)]
    for i, name in enumerate(["program", "1", "input-3", "guest-1"]):
        words += ["--omt-output", "%s=127.0.0.1:%d" % (name, 6500 + i)]
    words += ["--omt-output", "master=127.0.0.1:6510", "--omt-output", "bus-A=127.0.0.1:6511"]
    d = Daemon(path, *words)
    check("an OMT source reaches the daemon", until(lambda: d.input(3).get("state") == "playing" and d.input(3)["pictures"] > 30), d.input(3))
    check("off air the source hears no tally", source.last("tally") .startswith("tally preview=False program=False"), source.last("tally"))
    d.do("/api/switch/preview", input=3)
    check("the source hears Preview", until(lambda: "preview=True program=False" in source.last("tally")), source.last("tally"))
    d.do("/api/switch/cut")
    check("the source hears Program", until(lambda: "program=True" in source.last("tally")), source.last("tally"))
    status = d.ask("/api/status") or {}
    check("the control API says the source is on Program", status.get("desired_program") == 3, status.get("desired_program"))
    d.do("/api/record/start")
    watchers = {name: Peer("watch", "omt://127.0.0.1:%d" % port, "seconds=16", "program=%d" % on)
                for name, port, on in [("program", 6500, 1), ("1", 6501, 0), ("input-3", 6502, 1), ("guest-1", 6503, 1), ("master", 6510, 1), ("bus-A", 6511, 0)]}
    check("the daemon hears its receivers' tally", until(lambda: d.output("program").get("program") and d.output("input-3").get("program")
          and d.output("1").get("receivers") and not d.output("1")["program"]), [d.output("program"), d.output("1")])
    reports = {name: w.report() for name, w in watchers.items()}
    for name in ("program", "1", "input-3"):
        picture_ok("the reference receives %s" % name, reports[name], "1280x720@30/1", lost=1)
        ages, sync = triple(reports[name], "age"), triple(reports[name], "sync")
        check("%s keeps picture and sound together" % name, abs(sync[1]) <= 40 and number(reports[name], "beats") >= 5, "ms late, least/median/most: " + reports[name].get("sync", ""))
        check("%s is recent" % name, 0 <= ages[0] < 200, "ms from source to receiver, median/99%/most: " + reports[name].get("age", ""))
    check("the reference receives master's sound", number(reports["master"], "blocks") > 300 and reports["master"].get("channels") == "2" and not reports["master"]["tones"].startswith("0:0"), brief(reports["master"]) or reports["master"])
    check("the reference receives bus A's sound", number(reports["bus-A"], "blocks") > 300 and reports["bus-A"].get("channels") == "2" and not reports["bus-A"]["tones"].startswith("0:0"), brief(reports["bus-A"]) or reports["bus-A"])
    check("a guest's source waits for its guest", number(reports["guest-1"], "pictures") == 0 and d.output("guest-1").get("fault") == "no_guest", d.output("guest-1"))
    row = d.input(3)
    check("nothing was damaged on the way in", row.get("corrupt") == 0 and row.get("dropped", 9) <= 3, row)
    d.do("/api/record/stop")
    time.sleep(2)
    d.end("show")
    source.stop()
    frames, stamped, missing, repeats, apart = recorded(whole_film(WORK + "/take%d.mp4" % (Daemon.count - 1)), 1280, 720, 30, 1)
    check("Program's recording holds the sender's frames", frames > 300 and stamped == frames and missing <= 1, "frames %d missing %d repeats %d" % (frames, missing, repeats))
    check("the recording keeps picture and sound together", len(apart) >= 4 and abs(apart[len(apart) // 2]) <= 40, "ms late " + " ".join("%.1f" % a for a in apart))
    frames, stamped, missing, repeats, apart = recorded(WORK + "/iso%d.mp4" % (Daemon.count - 1), 1280, 720, 30, 1, settle=1)
    check("the source's own recording does too, from its first second on", frames > 300 and stamped == frames and missing <= 1 and len(apart) >= 4 and abs(apart[len(apart) // 2]) <= 40,
          "frames %d missing %d repeats %d ms late %s" % (frames, missing, repeats, " ".join("%.1f" % a for a in apart)))


def case_restarts():
    """Either side leaves and comes back; the daemon stays."""
    path = bundle("restarts%d" % Daemon.count, 1280, 720, 30, 1, {3: network()}, program=3, preview=2)
    source = Peer("play", "Studio", "seconds=120")
    port = source.port()
    d = Daemon(path, "--omt-input", "3=127.0.0.1:%d" % port, "--omt-output", "program=127.0.0.1:6500")
    until(lambda: d.input(3).get("pictures", 0) > 10)
    watcher = Peer("watch", "omt://127.0.0.1:6500", "seconds=45")
    until(lambda: watcher.last("first"))
    for turn in range(2):
        before = d.input(3).get("generation", 0)
        source.stop()
        check("the daemon notices that its source left", until(lambda: d.input(3).get("state") == "recovering"), d.input(3).get("state"))
        source = Peer("play", "Studio", "seconds=120")
        same = source.port() == port
        check("and takes it back", same and until(lambda: d.input(3).get("state") == "playing" and d.input(3)["generation"] > before), "generation %s" % d.input(3).get("generation"))
    r = watcher.report()
    check("the receiver stayed connected meanwhile", number(r, "pictures") > 600 and number(r, "worst") >= 0, brief(r))
    watcher = Peer("watch", "omt://127.0.0.1:6500", "seconds=6")
    picture_ok("a receiver that comes back gets the source again", watcher.report(), "1280x720@30/1", lost=1)
    watcher = Peer("watch", "omt://127.0.0.1:6500", "seconds=40")
    until(lambda: watcher.last("first"))
    d.end("restarts")
    d = Daemon(path, "--omt-input", "3=127.0.0.1:%d" % port, "--omt-output", "program=127.0.0.1:6500")
    check("a receiver finds the restarted daemon by itself", until(lambda: watcher.last("resumed"), 20), watcher.last("resumed"))
    watcher.stop()
    d.end("restarts")
    source.stop()


def case_names():
    """Found by name: a discovery server, then DNS-SD."""
    settings = os.environ["OMT_STORAGE_PATH"] + "/settings.xml"
    with open(settings, "w") as f:
        f.write('<?xml version="1.0" encoding="utf-8"?><Settings><DiscoveryServer>omt://127.0.0.1:6399</DiscoveryServer></Settings>')
    server = Process("directory%d" % Daemon.count, [os.environ["DOTNET_ROOT"] + "/dotnet", REF + "/bin/omt_reference.dll", "directory", "6399", "90"])
    until(lambda: server.last("ready"))
    source = Peer("play", "Listed", "seconds=60")
    print("  the source is", source.name())
    host = os.uname().nodename.split(".")[0]
    path = bundle("names%d" % Daemon.count, 1280, 720, 30, 1, {3: network()}, program=3, preview=2)
    d = Daemon(path, "--omt-input", "3=%s@127.0.0.1" % source.name(), "--omt-discovery", "127.0.0.1:6399", "--omt-output", "program=127.0.0.1:6500",
               "--omt-output-name", "program=Main Show")
    if not check("the daemon finds a source on the discovery server", until(lambda: d.input(3).get("state") == "playing"), d.input(3)):
        print("  host", host, "|", source.text()[-300:])
    r = Peer("watch", host + " (Main Show)", "seconds=8").report()
    picture_ok("the reference finds the daemon on the discovery server", r, "1280x720@30/1", lost=1)
    d.end("names")
    source.stop()
    server.stop()
    os.remove(settings)
    path = bundle("said%d" % Daemon.count, 1280, 720, 30, 1, {})
    d = Daemon(path, "--omt-output", "program=10.77.0.1:6500", "--omt-output-name", "program=On Air",
               "--omt-allow-peer", "10.77.0.1", "--omt-advertise")
    check("the daemon announces itself by DNS-SD", until(lambda: d.output("program").get("advertised")), d.output("program"))
    browse = until(lambda: next((l for l in subprocess.run(["avahi-browse", "-trp", "_omt._tcp"], capture_output=True, text=True).stdout.splitlines()
                                 if l.startswith("=") and "On" in l and ";6500;" in l), ""), 20)
    print("  " + browse)
    name = re.sub(r"\\(\d{3})", lambda m: chr(int(m[1])), browse.split(";")[3]) if browse else "?"
    r = Peer("watch", name, "seconds=10").report()
    check("the reference finds the daemon by DNS-SD", r.get("shape") == "1280x720@30/1" and number(r, "pictures") > 60, brief(r) or r)
    d.end("names")


def case_twins():
    """Two real senders of one name. The one that was admitted by name is kept (IN-026)."""
    turn, admin = Daemon.count, secrets.token_hex(32)
    here, there, own = "10.78.%d.1" % (turn % 200), "10.78.%d.2" % (turn % 200), "tw%da" % turn
    # The other machine: a network of its own, the same host name.
    gate = "%s/other%d" % (WORK, turn)
    dll = [os.environ["DOTNET_ROOT"] + "/dotnet", REF + "/bin/omt_reference.dll"]
    settings = os.environ["OMT_STORAGE_PATH"] + "/settings.xml"
    with open(settings, "w") as f:
        f.write('<?xml version="1.0" encoding="utf-8"?><Settings><DiscoveryServer>omt://%s:6399</DiscoveryServer></Settings>' % here)

    def other(name, seconds):
        os.path.exists(gate) and os.remove(gate)
        p = Process("other%d-%d" % (turn, int(time.time() * 1000)), ["unshare", "-n", "sh", "-c", 'while [ ! -e "$0" ]; do sleep 0.1; done; exec "$@"', gate, *dll, "play", name, "seconds=%d" % seconds])
        time.sleep(0.5)
        run = lambda *w: subprocess.run(w, check=True)
        run("ip", "link", "add", own, "type", "veth", "peer", "name", "tw%db" % turn, "netns", str(p.p.pid))
        run("ip", "addr", "add", here + "/24", "dev", own)
        run("ip", "link", "set", own, "up")
        for words in (["link", "set", "lo", "up"], ["addr", "add", there + "/24", "dev", "tw%db" % turn], ["link", "set", "tw%db" % turn, "up"]):
            run("nsenter", "-t", str(p.p.pid), "-n", "ip", *words)
        open(gate, "w").close()
        return p

    # Its network must be there before the server can listen on it.
    twin = other("Cam", 240)
    server = Process("directory-twins%d" % turn, [*dll, "directory", "6399", "300", here])
    ok = until(lambda: server.last("ready") and twin.last("ready port="), 40)
    check("another machine announces a sender", ok, twin.last("ready port="))
    name = twin.last("ready port=").split("name=")[-1]
    path, control = bundle("twins%d" % turn, 1280, 720, 30, 1, {}), free_port()
    os.environ["FREEMIX_ADMIN_TOKEN"] = admin
    os.makedirs("%s/twins%d" % (WORK, turn), 0o700)
    begin = lambda: Daemon(path, "--control-listen", "127.0.0.1:%d" % control, "--admissions", "%s/twins%d/a.json" % (WORK, turn), "--omt-discovery", here + ":6399")
    d = begin()

    def cli(*words):
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % control, *words], env=dict(os.environ, FREEMIX_CONTROL_TOKEN=admin), capture_output=True, text=True, timeout=60)
        return r.returncode, r.stdout + r.stderr

    def row(number):
        return next((l for l in cli("source")[1].splitlines() if l.startswith("source id=%d " % number)), "")

    linked = lambda p: re.findall(r"connections=(\d+)", p.text())
    twin_port = twin.last("ready port=").split("=")[1].split()[0]
    code, said = cli("source", "admit", "Far", "omt", "sender=" + name)
    check("a sender is admitted by name and pinned to where it is", code == 0 and "%s:%s" % (there, twin_port) in said, said.strip())
    code, said = cli("source", "admit", "Again", "omt", "sender=" + name)
    check("the same sender is not admitted twice", code != 0 and "admitted already" in said, said.strip())
    cli("source", "revoke", "2")
    code, said = cli("source", "admit", "Ghost", "omt", "sender=" + name + "x")
    check("a name nobody announces is refused", code != 0 and "lists no sender" in said, said.strip())
    cli("source", "revoke", "3")
    code, said = cli("input", "add", "24", "Far", "admission:1")
    check("it becomes an input", code == 0, said.strip())
    check("and plays", until(lambda: d.input(24).get("state") == "playing" and d.input(24)["pictures"] > 30), d.input(24))
    first = d.input(24).get("generation")

    # The same name here, on the machine of the server itself. libomtnet's server
    # keeps one entry for a name and port, so nobody hears of the first of these.
    hidden = Peer("play", "Cam", "seconds=200")
    check("a second sender has the same name and port", hidden.name() == name and hidden.port() == int(twin_port), hidden.last("ready port="))
    time.sleep(3)
    check("NOTE the server does not list it", d.input(24).get("fault") is None, d.input(24).get("fault"))
    near = Peer("play", "Cam", "seconds=200")
    check("a third has the same name and another port", near.name() == name and near.port() != int(twin_port), near.last("ready port="))
    near_port = near.port()
    check("the other is reported on the input", until(lambda: d.input(24).get("fault") == "sender_elsewhere", 30), d.input(24))
    check("and beside the admission", until(lambda: "another sender now announces this name" in row(1)), row(1))
    seen = d.input(24)
    check("the first goes on playing", seen.get("state") == "playing" and seen["generation"] == first, seen)
    code, said = cli("source", "admit", "Which", "omt", "sender=" + name)
    check("a name with two senders is not admitted", code != 0 and "more than one sender" in said, said.strip())
    cli("source", "revoke", "4")

    twin.stop()
    check("the first leaves", until(lambda: d.input(24).get("state") != "playing"), d.input(24).get("state"))
    before, until_when = d.input(24)["pictures"], time.time() + 40
    calm, others = True, lambda: set(linked(near) + linked(hidden))
    while time.time() < until_when:
        seen = d.input(24)
        calm = calm and seen.get("state") != "playing" and seen.get("pictures") == before
        time.sleep(0.5)
    check("for 40 s no other is followed", calm and near.alive() and hidden.alive() and others() == {"0"}, "%s; connections to the others: %s" % (d.input(24), others()))

    # A restarted daemon knows the place, not only the name.
    d.end("twins")
    d = begin()
    time.sleep(15)
    check("nor by the daemon after a restart", d.input(24).get("state") != "playing" and others() == {"0"} and "%s:%s" % (there, twin_port) in row(1), row(1))

    twin = other("Cam", 120)
    same = until(lambda: twin.last("ready port="), 40).split("=")[1].split()[0] == twin_port if until(lambda: twin.last("ready port="), 40) else False
    check("the first is taken back where it was", same and until(lambda: d.input(24).get("state") == "playing" and d.input(24)["pictures"] > 30, 60), d.input(24))
    check("the others never saw a connection", near.alive() and hidden.alive() and others() == {"0"}, "port %s: %s" % (near_port, others()))

    # Anybody may take an entry off the server's list. It says nothing about the sender.
    for one in (near, hidden):
        one.stop()
    time.sleep(2)
    known = d.input(24).get("generation")
    text = ("<OMTAddress><Name>%s</Name><Port>%s</Port><Addresses><IPAddress>%s</IPAddress></Addresses><Removed>True</Removed></OMTAddress>" % (name, twin_port, there)).encode()
    with socket.create_connection((here, 6399), 5) as s:
        s.sendall(struct.pack("<BBqHi", 1, 1, 0, 0, len(text)) + text)
        time.sleep(1)
    check("a delisted sender is reported as that", until(lambda: d.input(24).get("delisted") is True), d.input(24))
    check("beside the admission too", until(lambda: "does not list it" in row(1)), row(1))
    seen = d.input(24)
    check("it is no loss: it plays on without a fault", seen.get("state") == "playing" and seen["generation"] == known and not seen.get("fault"), seen)
    # A second real sender, and the server gives the first one's address to its name. Anybody can have that listed.
    # It must not have the first one's port itself: the server keeps one entry for a name and port.
    with socket.socket() as busy:
        busy.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        busy.bind(("0.0.0.0", int(twin_port)))
        busy.listen(1)
        thief = Peer("play", "Thief", "seconds=200")
        port = thief.port()

    # libomtnet's server lists an entry at the address its connection comes from, for as
    # long as that is open. So the lie is told by a second program on the first one's machine.
    lie = "<OMTAddress><Name>%s</Name><Port>%s</Port><Addresses></Addresses><Removed>False</Removed></OMTAddress>" % (thief.name(), twin_port)
    LIAR = "import socket,struct,sys,time; t=sys.argv[2].encode(); s=socket.create_connection((sys.argv[1],6399),5); s.sendall(struct.pack('<BBqHi',1,1,0,0,len(t))+t); print('listed',flush=True); time.sleep(300)"

    def firing():
        r = cli("alerts", "--json")[1]
        return [a["rule"] for a in json.loads(r)["health"]["alerts"] if a["rule"].startswith("Omt")] if r.startswith("{") else [r[:200]]
    check("no alert while each has its own address", port not in (0, int(twin_port)) and firing() == [] and d.input(24).get("claimed") is False, firing())
    liar = Process("liar%d" % turn, ["nsenter", "-t", str(twin.p.pid), "-n", sys.executable, "-c", LIAR, here, lie])
    check("another program there lists the address as its own", until(lambda: "listed" in liar.text(), 10), liar.text())
    check("a false listing of the address is reported", until(lambda: d.input(24).get("claimed") is True), d.input(24))
    check("and is an alert", until(lambda: firing() == ["OmtAddressClaimed"]) and "firing omt_address_claimed warning" in cli("alerts")[1], firing())
    check("and stands beside the admission", until(lambda: "under its own name" in row(1)), row(1))
    seen = d.input(24)
    check("the admitted one plays on", seen.get("state") == "playing" and seen["generation"] == known and not seen.get("fault"), seen)
    twin.stop()
    check("then it leaves", until(lambda: d.input(24).get("state") != "playing"), d.input(24).get("state"))
    time.sleep(6)
    check("nobody takes its place meanwhile", d.input(24).get("state") != "playing" and d.input(24).get("claimed") is True and linked(thief) in ([], ["0"]), "%s; connections to the other: %s" % (d.input(24), linked(thief)))
    # The liar still holds that machine's network, so the sender comes back into it.
    twin = Process("back%d" % turn, ["nsenter", "-t", str(liar.p.pid), "-n", *dll, "play", "Cam", "seconds=120"])
    up = time.time()
    check("it is taken back while the false listing stands", until(lambda: d.input(24).get("state") == "playing" and d.input(24)["pictures"] > 30, 60) and d.input(24).get("claimed") is True and firing() == ["OmtAddressClaimed"], "after %.1f s, %s" % (time.time() - up, d.input(24)))
    d.end("twins")
    d = begin()
    check("a restarted daemon dials it too", until(lambda: d.input(24).get("state") == "playing" and d.input(24)["pictures"] > 30, 30) and until(lambda: d.input(24).get("claimed") is True), d.input(24))
    check("the other never saw a connection", thief.alive() and linked(thief) in ([], ["0"]), linked(thief))
    liar.stop()
    check("the alert ends with the false listing", until(lambda: d.input(24).get("claimed") is False and firing() == [], 30), "%s %s" % (d.input(24), firing()))
    thief.stop()
    text = ("<OMTAddress><Name>%s</Name><Port>%s</Port><Addresses><IPAddress>%s</IPAddress></Addresses><Removed>True</Removed></OMTAddress>" % (name, twin_port, there)).encode()
    with socket.create_connection((here, 6399), 5) as s:
        s.sendall(struct.pack("<BBqHi", 1, 1, 0, 0, len(text)) + text)
        time.sleep(1)
    d.end("twins")
    d = begin()
    check("a restarted daemon reaches it without the list", until(lambda: d.input(24).get("state") == "playing" and d.input(24)["pictures"] > 30, 30), d.input(24))
    # The daemon says so once the server has had the time to tell all it knows.
    check("and then says that it is not listed", until(lambda: d.input(24).get("delisted") is True, 20) and d.input(24).get("state") == "playing", d.input(24))
    twin.stop()
    server.stop()
    check("the sender and the server are gone", until(lambda: d.input(24).get("state") != "playing"), d.input(24).get("state"))
    twin = other("Cam", 120)
    up = time.time()
    check("the sender alone is taken back", until(lambda: d.input(24).get("state") == "playing" and d.input(24)["pictures"] > 30, 60), "after %.1f s, %s" % (time.time() - up, d.input(24)))
    d.end("twins")
    twin.stop()
    subprocess.run(["ip", "link", "del", own], stderr=subprocess.DEVNULL)
    os.remove(settings)
    del os.environ["FREEMIX_ADMIN_TOKEN"]


def case_deep():
    """Ten bits in, through the linear renderer, and out."""
    path = bundle("deep%d" % Daemon.count, 512, 720, 30, 1, {3: network()}, program=3, preview=2)
    source = Peer("play", "Deep", "seconds=60", "kind=p216", "w=512", "h=720")
    alone = number(Peer("watch", "omt://127.0.0.1:%d" % source.port(), "seconds=4", "format=deep", "quality=High").report(), "levels")
    check("the reference alone keeps every 10-bit step", alone == 16, "%d of 16" % alone)
    levels = {}
    for linear in (False, True):
        words = ["--omt-input", "3=127.0.0.1:%d" % source.port(), "--omt-input-quality", "3=high", "--omt-output", "program=127.0.0.1:6500", "--omt-output-mode", "program=vmx10"]
        d = Daemon(path, *words, *(["--linear-video"] if linear else []))
        until(lambda: d.input(3).get("pictures", 0) > 10)
        r = Peer("watch", "omt://127.0.0.1:6500", "seconds=10", "format=deep", "quality=High").report()
        levels[linear] = number(r, "levels")
        good = r.get("shape") == "512x720@30/1" and r["codec"] == "P216" and r.get("flags") == "HighBitDepth" and number(r, "worst") <= CLOSE and number(r, "pictures") > 60
        check("10 bits out, linear video %s" % ("on" if linear else "off"), good, brief(r))
        d.end("deep")
    check("linear video keeps the steps that 8 bits lose", levels[True] == 16 and levels[False] <= 6, "%d of 16 against %d" % (levels[True], levels[False]))
    source.stop()


def wide_map(project):
    """Six channels in; the third and fifth to the left and right of the show."""
    for strip in project["input_audio_strips"]:
        if strip["input"]["value"] == 3:
            strip["state"]["channel_map"] = {"channels": 6, "routes": [{"source": 2, "side": "Left", "gain_millidb": 0, "inverted": False}, {"source": 4, "side": "Right", "gain_millidb": 0, "inverted": False}]}


def case_camera():
    """More than two channels at another sample rate, and a camera moved through its OMT connection."""
    path = bundle("camera%d" % Daemon.count, 1280, 720, 30, 1, {3: network()}, program=3, preview=2, change=wide_map)
    source = Peer("play", "Camera", "seconds=60", "channels=6", "hz=44100")
    visca, control = free_port(), free_port()
    d = Daemon(path, "--omt-input", "3=127.0.0.1:%d" % source.port(), "--omt-input-ptz", "3=%d" % visca, "--ptz", "3=127.0.0.1:%d,presets=4" % visca,
               "--omt-output", "program=127.0.0.1:6500", "--control-listen", "127.0.0.1:%d" % control)
    until(lambda: d.input(3).get("pictures", 0) > 30)
    watcher = Peer("watch", "omt://127.0.0.1:6500", "seconds=10")

    def board(*words):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR, FREEMIX_OPERATOR_TOKEN=OPERATOR)
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % control, "ptz", *words], env=env, capture_output=True, text=True, timeout=30)
        return r.returncode, (r.stdout + r.stderr).strip().replace("\n", " / ")

    seen = until(lambda: next((t for c, t in [board("status")] if c == 0 and "ready" in t), ""), 10)
    check("the PTZ desk reaches the camera inside the OMT connection", seen, seen or board("status"))
    code, said = board("recall", "3", "2")
    check("a preset is recalled through OMT", code == 0 and until(lambda: 'Command="8101043F0202FF"' in source.text()), said)
    code, said = board("stop", "3")
    check("the camera confirms that it stopped", code == 0, said)
    r = watcher.report()
    picture_ok("channels 3 and 5 of 6, resampled from 44.1 kHz, reach Program", r, "1280x720@30/1", lost=1, tones=["(74[5-9]|75[0-5]):2[45]\\d", "(124[3-9]|125[0-7]):2[45]\\d"])
    d.end("camera")
    source.stop()


CASES = {"show": case_show, "restarts": case_restarts, "names": case_names, "twins": case_twins, "deep": case_deep, "camera": case_camera}
begin = time.time()
rounds = int(os.environ.get("OMT_ROUNDS", "3"))
for turn in range(rounds):
    print("--- round %d of %d at %.0f s" % (turn + 1, rounds, time.time() - begin), flush=True)
    for case in sys.argv[1:] or CASES:
        CASES[case]()
finish()
