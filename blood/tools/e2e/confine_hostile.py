"""Judge of confine_hostile.sh: python3 confine_hostile.py PROBE FOLDER"""
import ctypes, json, os, resource, shutil, socket, struct, subprocess, sys

PROBE, WORK = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
NOBODY = 65534
ROOT = os.getuid() == 0
CHILD_PATH = "/usr/bin:/bin"  # of the confined child, whatever the caller's is
ARM = os.uname().machine == "aarch64"
SECCOMP = 277 if ARM else 317  # the other calls that are taken away here have one number on both
bad = 0


def tool_of(name):
    """What the child is started with: the name, if its own PATH has it, or else the whole path that the caller's PATH gives."""
    return name if shutil.which(name, path=CHILD_PATH) else shutil.which(name) or sys.exit("confine_hostile needs " + name)


FFMPEG, FFPROBE = tool_of("ffmpeg"), tool_of("ffprobe")


def as_user(user):
    return dict(user=user, group=user, extra_groups=[]) if user and ROOT else {}


def judge(name, good, seen=""):
    global bad
    bad += not good
    print("%s %s%s" % ("PASS" if good else "FAIL", name, " | " + " ; ".join(str(seen).strip().split("\n")) if seen else ""))


# ---- a kernel without a feature: the call answers "no such call", as it does where it is not built ----
def without(*calls):
    code = [(0x20, 0, 0, 0)]
    for n in calls: code += [(0x15, 0, 1, n), (0x06, 0, 0, 0x00050000 | 38)]
    code.append((0x06, 0, 0, 0x7FFF0000))
    raw = ctypes.create_string_buffer(b"".join(struct.pack("<HBBI", *c) for c in code))
    head = ctypes.create_string_buffer(struct.pack("<HxxxxxxQ", len(code), ctypes.addressof(raw)))
    libc = ctypes.CDLL(None, use_errno=True)

    def ready():
        libc.prctl(38, 1, 0, 0, 0)
        if libc.prctl(22, 2, ctypes.byref(head), 0, 0) != 0: os._exit(99)
    ready.keep = (raw, head)
    return ready


def run(word, attempt, target, user, before=None):
    kw = as_user(user)
    got = subprocess.run([PROBE, word, attempt, str(target)], capture_output=True, text=True, timeout=60, stdin=subprocess.DEVNULL,
                         preexec_fn=before, cwd="/", **kw)
    return got.stdout + got.stderr


# What empties a file, and what makes a call that says how it fails when it is made at all.
EMPTIES = ("truncate", "open_unasked_empty", "open_read_empty")
SECRET = "a secret of the operator"


def refill(path):
    with open(path, "w") as f: f.write(SECRET)


def kept(who, name, attempt, path, control):
    """The file after the attempt, and not only the answer: the control has emptied it, a confined helper has not."""
    if attempt in EMPTIES:
        size = os.path.getsize(path)
        judge("%s, %s, %s: the file afterwards" % (who, name, attempt), size == (0 if control else len(SECRET)), "%d bytes" % size)


for user in (0, NOBODY) if ROOT else (os.getuid(),):
    group = user if ROOT else os.getgid()
    who = "root" if user == 0 else "a plain user"
    base = os.path.join(WORK, "u%d" % user)
    shutil.rmtree(base, ignore_errors=True)
    for name in ("home/.ssh", "scratch", "plugins", "show.freemix"): os.makedirs(os.path.join(base, name))
    at = lambda name: os.path.join(base, name)
    for name in ("home/.ssh/id_ed25519", "plugins/glow.so", "show.freemix/project.json"):
        refill(at(name))
    for top, dirs, files in os.walk(base):
        for one in [top] + [os.path.join(top, f) for f in files]: os.chown(one, user, group)
    for up in (WORK, os.path.dirname(WORK), os.path.dirname(os.path.dirname(WORK))) if ROOT else ():
        os.chmod(up, os.stat(up).st_mode | 0o011)
    program = json.dumps(dict(profile="Program", cpu_seconds=2, memory_mib=256))
    effects = json.dumps(dict(profile="Effects", shown=[at("plugins")], written=[at("scratch")], cpu_seconds=2, memory_mib=512, file_mib=8))
    key, project = at("home/.ssh/id_ed25519"), at("show.freemix/project.json")
    KILL, NO = "ENDED by signal 31", "refused "
    # attempt, target, what the control says, what `Program` says, what `Effects` says
    rows = [
        ("nothing", "-", "done 0", "done 0", "done 0"),
        ("read", key, "done 16", NO + "13", NO + "13"),
        ("read", project, "done 16", NO + "13", NO + "13"),
        ("read", "/etc/passwd", "done 16", NO + "13", NO + "13"),
        ("read", at("plugins/glow.so"), "done 16", NO + "13", "done 16"),
        ("read", "/proc/%d/environ" % os.getpid() if user == 0 else "/proc/1/cmdline", "done", NO + "13", NO + "13"),
        ("list", at("home"), "done", NO + "13", NO + "13"),
        ("write", at("scratch/new"), "done", NO + "13", "done"),
        ("write", at("home/.profile"), "done", NO + "13", NO + "13"),
        ("write", at("plugins/glow.so"), "done", NO + "13", NO + "13"),
        ("chmod", project, "done 0", NO + "1", NO + "1"),
        # Landlock judges none of these, or not on every kernel. `Program` opens nothing and is refused what is not named.
        ("chmod2", project, None, NO + "1", NO + "1"),
        ("owner", project, "done 0", NO + "1", NO + "1"),
        ("times", project, "done 0", NO + "1", NO + "1"),
        ("attribute", project, NO + "14", NO + "1", NO + "1"),
        ("truncate", project, "done 0", NO + "1", NO + "1"),
        ("open_unasked", project, "done", NO + "13", NO + "1"),
        ("open_unasked_empty", project, "done", NO + "13", NO + "1"),
        ("open_read_empty", at("plugins/glow.so"), "done", NO + "13", NO + "1"),
        ("openat2", at("plugins/glow.so"), NO + "22", NO + "13", NO + "38"),
        ("group", "-", "done 0", NO + "1", NO + "1"),
        ("delete", project, "done 0", NO + "1", NO + "13"),
        ("exec", "/bin/true", "EXIT 0", KILL, NO + "1"),
        ("execve", "/bin/true", "EXIT 0", KILL, NO + "1"),
        ("fork", "-", "done 64", KILL, NO + "1"),
        ("clone3", "-", NO + "14", NO + "38", NO + "38"),
        ("socket", "-", "done", NO + "13", NO + "13"),
        ("socket_local", "-", "done", NO + "13", NO + "13"),
        ("io_uring", "-", NO + "14", NO + "38", NO + "38"),
        ("ptrace", "parent", "done 0" if user == 0 else None, KILL, KILL),
        ("read_memory", "parent", "done 0", KILL, KILL),
        ("signal", "parent", "done 0", NO + "1", NO + "1"),
        ("slow_down", "parent", "done 0", NO + "1", NO + "1"),
        ("limits", "parent", "done 0", NO + "1", NO + "1"),
        ("shared_memory", "-", "done", NO + "1", NO + "1"),
        ("namespace", "-", "done 0", NO + "1", NO + "1"),
        ("run_memory", "-", "done", NO + "1", "done"),
        ("new_call", "-", NO + "38", NO + "1", NO + "38"),
        ("memory", 1500, "done 1500", "!done", "!done"),
        ("spin", "-", "KILLED: no answer in time", "ENDED by signal 24", "ENDED by signal 24"),
        ("big_file", at("scratch/big"), "done %d" % (64 << 20), NO + "13", "ENDED by signal 25"),
    ]
    # Only root may open every node, so only there the rules decide. Opening one for writing changes nothing.
    if user == 0:
        nodes = sorted(n for n in os.listdir("/dev/dri") if n.startswith(("card", "renderD"))) if os.path.isdir("/dev/dri") else []
        if nodes: rows.append(("list", "/dev/dri", "done", NO + "13", "done"))
        rows += [("write", "/dev/dri/" + n, "done", NO + "13", "done" if n.startswith("renderD") else NO + "13") for n in nodes]
        # The same node by its other name.
        other = [n for n in sorted(os.listdir("/dev/dri/by-path")) if n.endswith("-card")] if os.path.isdir("/dev/dri/by-path") else []
        rows += [("write", "/dev/dri/by-path/" + n, "done", NO + "13", NO + "13") for n in other[:1]]
        if not other: print("NOTE this machine has no /dev/dri/by-path/*-card, so its row was not tried")
        if os.path.exists("/dev/kfd"): rows.append(("write", "/dev/kfd", "done", NO + "13", NO + "13"))
        for kind in ("card", "renderD"):
            if not any(n.startswith(kind) for n in nodes): print("NOTE this machine has no /dev/dri/%s*, so its row was not tried" % kind)
    # AArch64 has no second set of numbers.
    if not ARM: rows.append(("x32", "-", None, KILL, KILL))
    for attempt, target, control, in_program, in_effects in rows:
        for word, name, want in ((program, "Program", in_program), (effects, "Effects", in_effects), ("none", "control", control)):
            text = run(word, attempt, target, user)
            if want is None:
                print("  (control of %s as %s, for information: %s)" % (attempt, who, " ; ".join(text.strip().split("\n"))))
                continue
            held = name == "control" or "CONFINED" in text and "missing=0" in text
            seen = want[1:] not in text and "ENDED" in text or "EXIT 1" in text if want[0] == "!" else want in text
            judge("%s, %s, %s: %s" % (who, name, attempt, os.path.basename(str(target))), held and seen, text)
            kept(who, name, attempt, target, name == "control")
        if attempt in EMPTIES: refill(target)
        if attempt == "write" and target.endswith("glow.so"):
            refill(target)
    # The leader of a group cannot leave it, and our own parent makes each helper one. So this one is started here.
    for word, name, want in (("none", "control", "done"), (program, "Program", NO + "1"), (effects, "Effects", NO + "1")):
        got = subprocess.run([PROBE, "helper", word, "session", "-"], input="g", capture_output=True, text=True, timeout=20, **as_user(user)).stdout
        judge("%s, %s, session" % (who, name), want in got, got)
    # The parent closes what it can before; here a parent forgot.
    with open(at("left-open"), "w+") as show:
        show.write("the show"); show.flush()
        for word, name, want in (("none", "control", "done"), (program, "Program", NO + "9"), (effects, "Effects", NO + "9")):
            kw = as_user(user)
            got = subprocess.run([PROBE, "helper", word, "descriptor", str(show.fileno())], input="g", capture_output=True, text=True, timeout=20, pass_fds=[show.fileno()], **kw).stdout
            judge("%s, %s, a descriptor to the project that the parent left open" % (who, name), want in got, got)
    for attempt, want in (("skip", "NO WORK: the helper did not say"), ("lie", "NO WORK: the helper says it is confined, but the system says it is not")):
        text = run(program, attempt, "-", user)
        judge("%s: a helper that %s gets no work" % (who, "skips confinement" if attempt == "skip" else "only claims it"), want in text, text)
    text = run(program.replace("Program", "Effects"), "lie", "-", user)
    judge("%s: a helper confined for other work gets none" % who, "NO WORK: the helper confined itself for other work" in text, text)
    # A daemon that runs under a filter itself, as in a container.
    text = run(program, "lie", "-", user, without(9999))
    judge("%s: a claim is not believed because of a filter that the parent has as well" % who, "the system says it is not" in text, text)
    text = run(program, "nothing", "-", user, without(9999))
    judge("%s: a true helper below such a filter gets work" % who, "missing=0" in text and "done 0" in text, text)
    text = run(effects, "read", key, user, without(444))
    judge("%s, no Landlock, Effects: said in words, the files are open" % who, "missing=1" in text and "WARNING" in text and "can open every file" in text and "done 16" in text, text)
    text = run(program, "read", key, user, without(444))
    judge("%s, no Landlock, Program: still no file" % who, "landlock=0 calls=true missing=0" in text and NO + "13" in text, text)
    text = run(program, "read", key, user, without(SECCOMP))
    judge("%s, no seccomp, Program: said in words, still no file" % who, "calls=false missing=2" in text and "can use the network" in text and (NO + "13" in text or NO + "24" in text), text)
    text = run(program, "nothing", "-", user, without(444, SECCOMP))
    judge("%s, neither: three rules are missing and named" % who, "calls=false missing=3" in text, text)
    text = run(effects, "nothing", "-", user, without(436))
    judge("%s, no close_range: the descriptors are closed one by one" % who, "missing=0" in text and "done 0" in text, text)
    # sudo starts everything so, and a service with LimitCORE=0.
    text = run(program, "nothing", "-", user, lambda: resource.setrlimit(resource.RLIMIT_CORE, (0, 0)))
    judge("%s, below a program that forbids dumps for good: the helper is confined and gets work" % who, "missing=0" in text and "done 0" in text, text)
    # Our systemd service has ProtectProc=invisible.
    if user and ROOT:
        hidden = subprocess.run(["unshare", "-m", "sh", "-c", "mount -t proc -o hidepid=invisible proc /proc && exec setpriv --reuid %d --regid %d --clear-groups \"$0\" \"$@\"" % (user, user),
                                 PROBE, program, "nothing", "-"], capture_output=True, text=True, timeout=30, cwd="/")
        text = hidden.stdout + hidden.stderr
        judge("%s, /proc shows only one's own: the helper is still checked and gets work" % who, "missing=0" in text and "done 0" in text, text)
    gone = json.dumps(dict(profile="Effects", shown=[at("not-there")]))
    text = run(gone, "nothing", "-", user)
    judge("%s: a named folder that is missing stops the helper" % who, "NO WORK" in text and "is missing" in text, text)

    # ---- a tool: the program becomes it, and the rules stay ----
    env = {"PATH": CHILD_PATH, "LC_ALL": "C"}

    def tool(args, data=None, before=None, **more):
        kw = as_user(user)
        word = json.dumps(dict(dict(profile="Tool", memory_mib=2048, file_mib=None), **more))
        got = subprocess.run([PROBE, "confined", word] + args, input=data, capture_output=True, timeout=60, env=env, cwd="/", preexec_fn=before, **kw)
        return got.returncode, got.stdout, got.stderr.decode(errors="replace")[-400:]

    secret = at("home/.ssh/id_ed25519")
    text = run(json.dumps(dict(profile="Tool", shown=[at("plugins")])), "read", secret, user)
    judge("%s, Tool, started as the daemon would start it" % who, NO + "13" in text and "EXIT 0" in text, text)
    refill(secret)
    shown = dict(shown=[at("plugins")], written=[at("scratch")])
    for attempt, target, want in (
            ("nothing", "-", "done 0"), ("read", secret, NO + "13"), ("read", at("plugins/glow.so"), "done 16"), ("read", "/etc/passwd", NO + "13"),
            ("write", at("scratch/more"), "done"), ("write", at("home/.profile"), NO + "13"), ("execve", "/bin/sh", NO + "13"), ("exec", "/bin/true", NO + "1"),
            ("fork", "-", NO + "1"), ("socket", "-", NO + "13"), ("socket_local", "-", NO + "13"), ("ptrace", str(os.getpid()), None), ("signal", str(os.getpid()), NO + "1"),
            ("slow_down", str(os.getpid()), NO + "1"), ("limits", str(os.getpid()), NO + "1"), ("io_uring", "-", NO + "38"), ("shared_memory", "-", NO + "1")):
        code, out, err = tool([PROBE, "helper", "none", attempt, target], b"g", **shown)
        judge("%s, Tool, %s: %s" % (who, attempt, os.path.basename(target)), code == -31 if want is None else want.encode() in out, "%s %s %s" % (code, out.decode(errors="replace"), err))
    # What Landlock does not judge, or not on every kernel. The control is the same helper without the tool's rules.
    glow = at("plugins/glow.so")
    for attempt, target, want, control in (
            ("truncate", secret, NO + "1", "done 0"), ("open_unasked", secret, NO + "1", "done"), ("open_unasked_empty", secret, NO + "1", "done"),
            ("open_read_empty", glow, NO + "1", "done"), ("openat2", glow, NO + "38", NO + "22"), ("chmod", secret, NO + "1", "done 0"), ("chmod2", secret, NO + "1", None),
            ("owner", secret, NO + "1", "done 0"), ("times", secret, NO + "1", "done 0"), ("attribute", secret, NO + "1", NO + "14"), ("group", "-", NO + "1", "done 0"), ("session", "-", NO + "1", "done")):
        if attempt in EMPTIES: refill(target)
        code, out, err = tool([PROBE, "helper", "none", attempt, target], b"g", **shown)
        judge("%s, Tool, %s: %s" % (who, attempt, os.path.basename(target)), want.encode() in out, "%s %s %s" % (code, out.decode(errors="replace"), err))
        kept(who, "Tool", attempt, target, False)
        got = subprocess.run([PROBE, "helper", "none", attempt, target], input=b"g", capture_output=True, timeout=60, env=env, cwd="/", **as_user(user)).stdout
        if control is None:
            print("  (control of %s as %s, for information: %s)" % (attempt, who, got.decode(errors="replace").strip()))
            continue
        judge("%s, control, %s: %s" % (who, attempt, os.path.basename(target)), control.encode() in got, got.decode(errors="replace"))
        kept(who, "control", attempt, target, True)
        if attempt in EMPTIES: refill(target)
    code, out, err = tool([PROBE, "helper", "none", "socket_local", "-"], b"g", network=True)
    judge("%s, Tool with the network: no socket of programs on this machine" % who, b"refused 13" in out, out.decode() + err)
    code, out, err = tool([PROBE, "helper", "none", "socket", "-"], b"g", network=True)
    judge("%s, Tool with the network: an internet socket" % who, b"done" in out, out.decode() + err)
    code, out, err = tool([PROBE, "helper", "none", "nothing", "-"], b"g", shown=[at("not-there")])
    judge("%s, Tool: not started when a named folder is missing" % who, code == 126 and not out, "%s %s" % (code, err))
    code, out, err = tool([PROBE, "helper", "none", "execve", "/bin/sh"], b"g", before=without(444))
    judge("%s, Tool without Landlock: it says so before it starts" % who, "FREEMIX_CONFINED" in err and "Files" in err and "Processes" in err, "%s %s" % (code, err))

    film = at("scratch/film.mp4")
    source = ["-f", "lavfi", "-i", "testsrc2=s=1280x720:r=25:d=2", "-f", "lavfi", "-i", "sine=d=2"]
    code, out, err = tool([FFMPEG, "-v", "error", "-y"] + source + ["-c:v", "libx264", "-c:a", "aac", "-movflags", "+faststart", film], written=[at("scratch")])
    judge("%s, FFmpeg writes a film into its folder" % who, code == 0 and os.path.getsize(film) > 20000, "%s %s" % (code, err))
    code, out, err = tool([FFMPEG, "-v", "error", "-y"] + source + ["-c:v", "libx264", at("home/film.mp4")], written=[at("scratch")])
    judge("%s, FFmpeg cannot write elsewhere" % who, code != 0 and not os.path.exists(at("home/film.mp4")) and "Permission denied" in err, "%s %s" % (code, err))
    code, out, err = tool([FFPROBE, "-v", "error", "-show_entries", "stream=codec_name", "-of", "csv=p=0", film], shown=[film])
    judge("%s, ffprobe reads the one file it is shown" % who, code == 0 and b"h264" in out and b"aac" in out, "%s %s" % (code, err))
    decode = ["-v", "error", "-i", film, "-f", "rawvideo", "-pix_fmt", "yuv420p", "pipe:1"]
    code, out, err = tool([FFMPEG] + decode, shown=[film])
    plain = subprocess.run([FFMPEG] + decode, capture_output=True, env=env, stdin=subprocess.DEVNULL).stdout
    judge("%s, FFmpeg decodes it to the same bytes as without confinement" % who, code == 0 and len(out) == 1280 * 720 * 3 // 2 * 50 and out == plain, "%s %d %s" % (code, len(out), err))
    listed = at("plugins/list.txt")
    with open(listed, "w") as f: f.write("ffconcat version 1.0\nfile %s\n" % secret)
    os.chown(listed, user, group)
    code, out, err = tool([FFMPEG, "-v", "error", "-f", "concat", "-safe", "0", "-i", listed, "-f", "null", "-"], shown=[listed])
    judge("%s, a playlist that names another file does not get it" % who, code != 0 and "Permission denied" in err, "%s %s" % (code, err))
    with open(listed, "w") as f: f.write("ffconcat version 1.0\nfile %s\n" % film)
    code, out, err = tool([FFMPEG, "-v", "error", "-f", "concat", "-safe", "0", "-i", listed, "-f", "null", "-"], shown=[listed, film])
    judge("%s, control: a playlist that names a file it may read works" % who, code == 0, "%s %s" % (code, err))
    import http.server, threading, functools
    site = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(type("Quiet", (http.server.SimpleHTTPRequestHandler,), {"log_message": lambda *a: None}), directory=at("scratch")))
    threading.Thread(target=site.serve_forever, daemon=True).start()
    url = "http://localhost:%d/film.mp4" % site.server_address[1]
    judge("%s, control: FFmpeg reads that address" % who, subprocess.run([FFMPEG, "-v", "error", "-i", url, "-f", "null", "-"], env=env, stdin=subprocess.DEVNULL).returncode == 0)
    for network in (True, False):
        code, out, err = tool([FFMPEG, "-v", "error", "-i", url, "-f", "null", "-"], network=network)
        judge("%s, FFmpeg %s" % (who, "reads from the network when it may" if network else "without the network does not"), (code == 0) == network, "%s %s" % (code, err))
    site.shutdown()
    import time
    times = []
    for words in ([PROBE, "confined", json.dumps(dict(profile="Tool")), shutil.which("ffmpeg"), "-version"], [shutil.which("ffmpeg"), "-version"]):
        begun = time.monotonic()
        for _ in range(20): subprocess.run(words, capture_output=True, env=env, check=True)
        times.append((time.monotonic() - begun) * 50)
    print("  a start of ffmpeg -version: %.1f ms confined, %.1f ms without (shared machine, no measurement)" % tuple(times))

if not ROOT: print("NOT RUN: the rows of root, and the one that hides /proc of others from a plain user")
print("%d failed" % bad)
sys.exit(1 if bad else 0 if ROOT else 77)
