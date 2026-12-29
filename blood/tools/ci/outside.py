"""What a script of tools/e2e changes outside its work folder: python3 outside.py BLOOD_DIR lists it.

Such a script has marks in the last column of MANIFEST.tsv, one for each thing, says the same at its top and puts it back when it ends, also
when it fails. test_ci.py compares. It reads the text, so it finds what is written as commands usually are and no trick to get past it."""
import glob
import os
import re
import sys

# The marks: `changes:` and one of these.
MARKS = {
    "tmp": "a folder of its own in /tmp, because another user must reach it or its paths must be short",
    "hosts": "/etc/hosts", "roots": "the system's trusted certificate authorities", "etc": "another file in /etc",
    "user": "an account of its own", "address": "an address on the loopback interface", "module": "kernel modules",
    "netns": "network namespaces with names", "disk": "a loop device and mounts of its own", "cgroup": "control groups",
}
# What present.sh lends is found by its name. The same done by hand is refused: nothing would give it back.
BORROWS = re.compile(r"\bborrow_(user|address|module|disk)s?\b(?!\(\))")
AT = r"(?:^|[;|&({!]|\bthen|\bdo|\belse|\bif)\s*"
BY_HAND = [
    ("user", re.compile(AT + r"(?:useradd|adduser|groupadd|usermod)\s")),
    ("module", re.compile(AT + r"(?:modprobe\s+(?!-)|insmod\s|rmmod\s)")),
    ("address", re.compile(AT + r"ip\s+(?:a|addr|address)\s+add\b[^|;&]*\bdev lo\b")),
]
# Python and shell alike.
MACHINE = [
    ("netns", re.compile(r"""\bip netns add\b|["']netns["'],\s*["']add["']""")),
    ("disk", re.compile(r"""\blosetup["']?,?\s+["']?-f\b|["']-o["'], ["']loop\b""")),
    ("cgroup", re.compile(r""">\s*["']?/sys/fs/cgroup/|\bmkdir\s+["']?/sys/fs/cgroup/""")),
]
LENDER = "present.sh"
# All that this one does as root lies in namespaces of its own.
OWN = "own_mount.sh"
STARTS = re.compile(r"(?m)^\s*(?:\( )?\. tools/e2e/(\w+\.sh)|\bsh tools/e2e/(\w+\.sh)")
# In a trap under `set -e` this ends the shell at once when the code is not 0, and what follows never runs.
GIVES_UP = re.compile(r"""(?:^|;|&&|\|\||')\s*\(exit "?\$""", re.M)
# What says whose process it is: a folder or a user of this run, or a parent. The name of a program is not enough.
WHOSE = re.compile(r"\$\{?(?:FM_WORK|SHARED|SOAK|root|ROOM|path|own|USER_NAME|WHO|one)\b|\s-P\s")
# run.1 is also the beginning of run.10.
NO_END = re.compile(r"""-f\s[^;|]*\$\{?(?:FM_WORK|SHARED|SOAK|root|ROOM)\}?(?=["'\s]|$)""")
# A timeout in a process group of its own does not hear the signal that ends the script. One that is alone in the shell, or behind `&`, does no harm.
TIMEOUT = re.compile(r"""(?<![\w./-])(?<!exec )timeout\s(?!--foreground\b)(?:-\w+\s\S+\s+)*["$0-9](?:(?!;|\|\||&&)[^\n])*""")
ASIDE = re.compile(r"(?<![>&<])&(?![>&])")
HEAD = "# Outside its work folder it changes "
OWN_MOUNTS = re.compile(r"\bunshare\b[^\n]*\s(?:-m\b|--mount\b)")
GUESTS = ("uvc_guest.sh",)  # runs in a virtual machine of its own
WRITES = re.compile(r"""(?:^|[\s;|&({!])(?:cp|mv|ln|install|mkdir|touch|tee|rm|chmod|chown|rsync|tar)\s(?:[^|;&<>]*?\s)??["']?(?P<a>/(?:etc|tmp|var|root|opt|usr|home|srv|run|lib)/[^\s"';|&)]*)["']?\s*(?:$|[;|&)}]|\d?>)
    |(?<![<=\-\w])\d?>>?\s*["']?(?P<b>/(?:etc|tmp|var|root|opt|usr|home|srv|run|lib)/[^\s"';|&)]*)""", re.X)
MKTEMP = re.compile(r"\bmktemp\b(?P<args>[^)`;|&]*)")
PYTHON = re.compile(r"""\btempfile\.(?:mkdtemp|mkstemp|TemporaryDirectory|NamedTemporaryFile)\((?![^)]*\bdir=)|\bopen\(\s*["'](?P<a>/(?:etc|tmp|var|root|opt|usr)/[^"']*)["']\s*,\s*["'][wa]
    |\b(?:makedirs|mkdir|rmtree|copy\w*|write_(?!text\b|bytes\b)\w+)\([^)\n]*["'](?P<b>/(?:etc|tmp|var|root|opt|usr)/[^"']*)["']
    |\bPath\(\s*["'](?P<c>/(?:etc|tmp|var|root|opt|usr)/[^"']*)["']\)\.(?:write_\w+|mkdir|touch|unlink|rmdir|rename|symlink_to|chmod)\(""", re.X)
# A recording of Program can go on in another file, so whoever reads it asks program_film.py, or `film` of lib.sh.
RECORDS = re.compile(r"""--record-program\b|\((?:self|d|show|studio)\.record\b|"-i", (?:self|d|show|studio)\.record\b|, (?:self|d|show|studio)\.record\]""")
ASKS = re.compile(r"\b(?:whole_film|film_parts|film_fault)\(|\$\(film ")
ONE_OF_SOME = re.compile(r"""-name ["'][^"']*\*\.(?:mkv|mp4|mov)["'][^\n]*\|\s*head -1""")
# These need not ask, and why.
FILMS = {
    **dict.fromkeys(("daemon_judge.py", "daemon_stop.py", "restart_daemon.py", "recorder_load.py", "soak_driver.py", "web_room_bar.py"), "judges every file, or fails if there are two"),
    **dict.fromkeys(("automix_daemon.py", "aux_bus_daemon.py", "ceiling_daemon.py", "ceiling_live.py", "loudness_daemon.py", "strip_dsp_daemon.py", "plugin_daemon.sh", "record_movie_large.py",
                     "studio_stop.py", "telestrator_show.py", "web_room_show.py"), "fails unless there is one file"),
    "record_disk.py": "is about the files itself",
    **dict.fromkeys(("capacity_daemon.py", "output_load.py", "picture_figures.py", "slow_disk.py", "wall_load.py"), "reads no film"),
    "install_effects.sh": "install_effects.py asks", "clip_grid.py": "recorded_frames of beat_launch.py asks",
    **dict.fromkeys(("rtc_daemon.py", "rtc_nat.py", "sip_video.py"), "Take of rtc_lib.py asks"), "replay_direct.py": "puts every file at its place in the session",
}


def wrong_films(tree):
    """The scripts that would judge the first file of a recording that went on in a second one."""
    out, needless = [], dict(FILMS)
    for path in sorted(glob.glob(os.path.join(tree, "tools/e2e/*.sh")) + glob.glob(os.path.join(tree, "tools/e2e/*.py"))):
        name = os.path.basename(path)
        with open(path, encoding="utf-8", errors="replace") as file:
            text = "\n".join(line for line in file.read().split("\n") if not line.lstrip().startswith("#"))
        for hit in ONE_OF_SOME.finditer(text):
            out.append("%s takes any one of the files: `%s`; `film` of lib.sh takes the right one" % (name, hit[0]))
        if RECORDS.search(text) and not ASKS.search(text):
            if name not in needless:
                out.append("%s records Program and does not ask program_film.py whether the film is in one file" % name)
            needless.pop(name, None)
    return out + ["%s need not be in FILMS" % name for name in sorted(needless) if os.path.exists(os.path.join(tree, "tools/e2e", name))]


def mark_of(path):
    if path.startswith("/etc/ssl/certs"):
        return "roots"
    return "hosts" if path == "/etc/hosts" else {"etc": "etc", "tmp": "tmp"}.get(path.split("/")[1], "other: " + path)


def commands(text):
    """The commands of a shell script without comments, without what another machine or a container runs, and without the text of its messages."""
    text = re.sub(r"\\\n\s*", " ", text)
    text = re.sub(r"(?ms)<<-?\s*'?\"?(\w+)'?\"?([^\n]*)\n.*?^\t*\1$", r"\2", text)
    for line in text.split("\n"):
        line = line.strip()
        if line.startswith("#") or "unshare" not in line and re.search(r"(?:^|[\s;&|{])(?:box|inside|quietly inside|guest|in_guest|again)\s", line):
            continue
        yield re.sub(r"""\b(?:fail|pass|echo) "[^"$]*\"""", "", line)


def direct(name, text):
    """{mark: the line} for one file by itself."""
    found = {}
    if name in GUESTS:
        return found
    if name.endswith(".py"):
        private = re.search(r"(?m)^import own_names\b", text)
        for line in text.split("\n"):
            for mark, pattern in MACHINE:
                if pattern.search(line) and not (mark == "netns" and private):
                    found.setdefault(mark, line.strip())
            hit = PYTHON.search(line.split("  # ")[0])
            if hit and not line.lstrip().startswith("#"):
                found.setdefault(mark_of(hit["a"] or hit["b"] or hit["c"] or "/tmp/"), line.strip())
        return found
    lines = list(commands(text))
    alone = "\n".join(lines)
    # In a network of its own an address is nobody else's, in mounts of its own a file is its own too.
    network, mounts = re.search(r"\bunshare\b[^\n]*\s(?:-n\b|--net\b)", alone), OWN_MOUNTS.search(alone)
    values = dict(re.findall(r"(?:^|[\s;])([A-Z_]+)=[\"']?(?:\$\{\w+:-)?(/[^\s\"'};]+)", alone))
    for line in lines:
        whole = re.sub(r"\$\{?([A-Z_]+)\}?", lambda m: values.get(m[1], m[0]), line)
        if name in (LENDER, OWN):
            continue
        for mark, pattern in MACHINE:
            if pattern.search(whole):
                found.setdefault(mark, line)
        for hit in BORROWS.finditer(line):
            found.setdefault(hit[1], line)
        for mark, pattern in BY_HAND:
            if pattern.search(whole) and not (mark == "address" and network):
                found.setdefault("by hand: " + mark, line)
        for hit in WRITES.finditer(whole):
            if not mounts:
                found.setdefault(mark_of(hit["a"] or hit["b"]), line)
        for hit in MKTEMP.finditer(whole):
            args = [a.strip("\"'") for a in hit["args"].split() if not a.startswith("-")]
            if not args or args[0].startswith("/"):
                found.setdefault(mark_of(args[0]) if args else "tmp", line)
    return found


def outside(tree):
    """{script: {mark: the line}}, with what the files that it sources and the Python of its name do."""
    texts = {}
    for path in glob.glob(os.path.join(tree, "tools/e2e/*.sh")) + glob.glob(os.path.join(tree, "tools/e2e/*.py")):
        with open(path, encoding="utf-8", errors="replace") as file:
            texts[os.path.basename(path)] = file.read()
    known = {name: direct(name, text) for name, text in texts.items()}

    def whole(name, seen):
        if name in seen or name not in texts:
            return {}
        seen.add(name)
        out = dict(known[name])
        if name.endswith(".sh"):
            code = "\n".join(l for l in texts[name].split("\n") if not l.lstrip().startswith("#"))
            for other in re.findall(r"tools/e2e/(\w+\.(?:sh|py))", code):
                out = dict(whole(other, seen), **out)
        else:
            for other in re.findall(r"(?m)^(?:from|import)\s+(\w+)", texts[name]):
                out = dict(whole(other + ".py", seen), **out)
        return out

    def judged(name):
        """Mounts of its own cover what its libraries write, too."""
        found = whole(name, set())
        if OWN_MOUNTS.search("\n".join(commands(texts[name]))):
            found = {mark: line for mark, line in found.items() if mark in ("tmp", "user", "module", "disk", "cgroup") or mark.startswith("by hand")}
        return found

    return {name: found for name in sorted(texts) if name.endswith(".sh") and (found := judged(name))}


def unfinished(tree):
    """The scripts whose clean-up does not run when they fail, or when they change the machine and are stopped. Not every shell runs a trap for EXIT then."""
    out, texts = [], {}
    for path in sorted(glob.glob(os.path.join(tree, "tools/e2e/*.sh"))):
        with open(path, encoding="utf-8", errors="replace") as file:
            texts[os.path.basename(path)] = file.read()
    for name, text in texts.items():
        for hit in GIVES_UP.finditer(text):
            if not re.search(r"\bset \+e\b", "\n".join(text[:hit.end()].split("\n")[-3:])):
                out.append("%s: after a failure `(exit $code)` ends its clean-up there; `set +e` belongs before it" % name)
    for name, text in texts.items():
        for line in commands(text):
            for call in re.findall(r"(?:^|[\s;|&({'])(?<!-v )((?:pkill|killall)\s(?:(?!;|\|\||&&).)*)", line):
                if name not in GUESTS and not WHOSE.search(call):
                    out.append("%s: `%s` also ends what another run has started: end_own of present.sh" % (name, call.strip()))
                elif name not in GUESTS and NO_END.search(call):
                    out.append("%s: `%s` also ends the run in a folder whose name goes on: end_own of present.sh, or a / behind it" % (name, call.strip()))
    # A library is judged with each script that uses it.
    changed, libraries = outside(tree), set()
    if os.path.exists(os.path.join(tree, "tools/e2e/MANIFEST.tsv")):
        with open(os.path.join(tree, "tools/e2e/MANIFEST.tsv"), encoding="utf-8") as file:
            libraries = {name for line in file if line.split()[:1] == ["#library"] for name in line.split()[1:]}
    for name in sorted(set(texts) - libraries):
        seen, todo = set(), [name]
        while todo:
            one = todo.pop()
            if one in seen or one not in texts:
                continue
            seen.add(one)
            todo += [a or b for a, b in STARTS.findall(texts[one])]
        traps = "\n".join(re.sub(r"trap - [^\n]*", "", texts[one]) for one in seen)
        if name not in changed and not re.search(r"(?m)^\s*trap\b[^\n]*\bEXIT\b", traps):
            continue
        if name not in GUESTS and not re.search(r"(?m)^\s*trap\b[^\n]*\bTERM\b", traps):
            out.append("%s: SIGTERM ends it without its clean-up: trap 'exit 143' TERM" % name)
        for one in sorted(seen):
            for line in commands(texts[one]) if name not in GUESTS else ():
                for hit in TIMEOUT.finditer(line):
                    if not ASIDE.search(hit[0]):
                        found = "%s: a stopped script waits for `%s` before its clean-up: timeout --foreground" % (one, hit[0].strip()[:80])
                        if found not in out:
                            out.append(found)
    return out


def wrong_rows(tree):
    """What MANIFEST.tsv and the heads of the scripts say about this and the scripts do not, or the other way round."""
    found, out, rows, libraries = outside(tree), [], {}, set()
    with open(os.path.join(tree, "tools/e2e/MANIFEST.tsv"), encoding="utf-8") as file:
        for line in file:
            cells = line.rstrip("\n").split("\t")
            if line.split()[:1] == ["#library"]:
                libraries.update(line.split()[1:])
            elif not line.startswith("#") and len(cells) >= 7:
                rows.setdefault(cells[0].split(" ")[0], set()).update(c[8:] for c in (cells + [""])[7].split(",") if c.startswith("changes:"))
    # A name in such a line is looked at no further, so one that slips in there would hide what its script does.
    out += ["%s has a row in MANIFEST.tsv and is also in a #library line" % name for name in sorted(libraries & set(rows))]
    out += ["%s in a #library line is not the name of a script" % name for name in sorted(libraries) if not re.fullmatch(r"\w+\.sh", name)]
    for name in sorted((set(found) | set(rows)) - libraries):
        does, says = set(found.get(name, {})), rows.get(name, set())
        for mark in sorted(does - set(MARKS)):
            out.append("%s may not do this: %s" % (name, found[name][mark]))
        if does & set(MARKS) != says:
            out.append("%s: MANIFEST.tsv says that it changes %s, the script changes %s" % (name, sorted(says), sorted(does)))
        path = os.path.join(tree, "tools/e2e", name)
        if not os.path.exists(path):
            continue
        with open(path, encoding="utf-8", errors="replace") as file:
            text = file.read()
        head = re.match(r"(?:#[^\n]*\n)*", text)[0]
        if bool(does) != (HEAD in head):
            out.append("%s: its head %s" % (name, "does not say what it changes: `%s ...`" % HEAD if does else "speaks of a change that it does not make"))
        if does and not re.search(r"(?m)^\s*trap\b[^\n]*\bEXIT\b", text) and not re.search(r"(?m)^\s*(?:\( )?\. tools/e2e/\w+\.sh|\bsh tools/e2e/", text):
            out.append("%s: nothing puts it back when it ends" % name)
    return out


if __name__ == "__main__":
    for script, marks in outside(sys.argv[1]).items():
        for mark, line in sorted(marks.items()):
            print("%s\t%s\t%s" % (script, mark, line[:150]))
