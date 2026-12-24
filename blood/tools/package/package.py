#!/usr/bin/env python3
"""Puts built executables into a release: a folder, a .tar.xz and a .deb.

  package.py layout BIN OUT PREFIX   the files of a release under OUT, with units for PREFIX
  package.py tar TREE OUT.tar.xz NAME
  package.py deb TREE OUT.deb        needs dpkg-deb
  package.py mac                     checks the data for the macOS app; builds nothing

The same input gives the same bytes: entries are sorted, belong to root and carry
SOURCE_DATE_EPOCH, or else a fixed time. Run it from blood/. It writes nothing but OUT.
"""
import hashlib, io, lzma, os, plistlib, re, shutil, subprocess, sys, tarfile

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WHEN = int(os.environ.get("SOURCE_DATE_EPOCH", "1766534400"))
MANIFEST = "share/freemix/manifest.tsv"


def stop(text):
    sys.exit("package.py: " + text)


def rows(path, cells):
    out = []
    for line in open(os.path.join(HERE, path), encoding="utf-8"):
        if line.strip() and not line.startswith("#"):
            row = line.rstrip("\n").split("\t")
            if len(row) != cells:
                stop("%s: wrong line %r" % (path, line))
            out.append(row)
    return out


def programs(system):
    """The names of a release, compared with the apps of this tree."""
    all_rows = rows("programs.tsv", 4)
    apps = set()
    for app in os.listdir(os.path.join(ROOT, "apps")):
        manifest = os.path.join(ROOT, "apps", app, "package.blood")
        if app.endswith("-probe") or not os.path.exists(manifest):
            continue
        entry = re.search(r'entry: "([^"]+)"', open(manifest, encoding="utf-8").read())
        apps.add((app, entry.group(1) if entry else "-"))
    if apps != {(r[0], r[1]) for r in all_rows}:
        stop("programs.tsv and apps/ differ: %s" % sorted(apps ^ {(r[0], r[1]) for r in all_rows}))
    return [r[0] for r in all_rows if r[2 if system == "linux" else 3] == "yes"]


def put(out, path, data, mode=0o644):
    full = os.path.join(out, path)
    os.makedirs(os.path.dirname(full), exist_ok=True)
    with open(full, "wb") as f:
        f.write(data)
    os.chmod(full, mode)


def read(*path):
    with open(os.path.join(*path), "rb") as f:
        return f.read()


def settle(out):
    """Fixed modes and times, so that nothing of this machine stays."""
    for base, dirs, files in os.walk(out, topdown=False):
        for name in files:
            os.utime(os.path.join(base, name), (WHEN, WHEN))
        os.chmod(base, 0o755)
        os.utime(base, (WHEN, WHEN))


def files_of(out):
    found = []
    for base, dirs, files in os.walk(out):
        for name in files:
            found.append(os.path.relpath(os.path.join(base, name), out))
    return sorted(found)


def layout(bin_dir, out, prefix):
    if os.path.exists(out):
        stop("%s already exists" % out)
    os.makedirs(out)
    names = programs("linux")
    for name in names:
        source = os.path.join(bin_dir, name)
        if not os.access(source, os.X_OK):
            stop("%s is missing: build it first" % source)
        put(out, "bin/" + name, read(source), 0o755)
    cli = os.path.join(out, "bin", "freemix-cli")

    def say(*args):
        env = {"PATH": os.environ["PATH"], "HOME": "/nonexistent", "LC_ALL": "C"}
        run = subprocess.run([cli, *args], capture_output=True, env=env, cwd="/")
        if run.returncode or not run.stdout or run.stderr:
            stop("freemix-cli %s: %s" % (" ".join(args), run.stderr.decode()))
        return run.stdout

    release = say("--version").decode().split()[1]
    if not re.fullmatch(r"\d+\.\d+\.\d+", release):
        stop("no release number: %r" % release)
    put(out, "lib/freemix/start", read(HERE, "start"), 0o755)
    for kind in ("system", "user"):
        unit = read(HERE, "systemd", kind + ".service").replace(b"@PREFIX@", prefix.encode())
        put(out, "lib/systemd/%s/freemix.service" % kind, unit)
    put(out, "share/freemix/service-options", read(HERE, "systemd", "default"))
    for name in sorted(os.listdir(os.path.join(ROOT, "locale"))):
        if name.endswith(".po"):
            put(out, "share/freemix/locale/" + name, read(ROOT, "locale", name))
    say("new", os.path.join(out, "share/freemix/example/example.freemix"), "--name", "Example")
    for base, dirs, files in os.walk(os.path.join(out, "share/freemix/example")):
        for name in files:
            full = os.path.join(base, name)
            if name.endswith(".lock") or os.path.getsize(full) == 0:
                os.remove(full)
            else:
                os.chmod(full, 0o644)
    put(out, "share/bash-completion/completions/freemix-cli", say("completions", "bash"))
    put(out, "share/zsh/vendor-completions/_freemix-cli", say("completions", "zsh"))
    put(out, "share/fish/vendor_completions.d/freemix-cli.fish", say("completions", "fish"))
    put(out, "share/man/man1/freemix-cli.1", say("manual"))
    put(out, "share/man/es/man1/freemix-cli.1", say("--lang", "es", "manual"))
    put(out, "share/man/ar/man1/freemix-cli.1", say("--lang", "ar", "manual"))
    put(out, "share/man/man1/freemixd.1", say("manual", "freemixd"))
    for name in ("INSTALL.md", "copyright"):
        put(out, "share/doc/freemix/" + name, read(HERE, name))
    for name in sorted(os.listdir(os.path.join(HERE, "licenses"))):
        put(out, "share/doc/freemix/licenses/" + name, read(HERE, "licenses", name))
    lines = ["# FreeMix %s for linux-%s: SHA-256, bytes, mode, path. This file itself is not in it." % (release, os.uname().machine)]
    total = 0
    for path in files_of(out):
        data = read(out, path)
        total += len(data)
        lines.append("%s\t%d\t%o\t%s" % (hashlib.sha256(data).hexdigest(), len(data), os.stat(os.path.join(out, path)).st_mode & 0o777, path))
    put(out, MANIFEST, ("\n".join(lines) + "\n").encode())
    settle(out)
    print("FreeMix %s: %d files, %d bytes" % (release, len(lines), total))


def tar(tree, out, name):
    raw = io.BytesIO()
    with tarfile.open(fileobj=raw, mode="w", format=tarfile.PAX_FORMAT) as archive:
        dirs = {os.path.dirname(p) for p in files_of(tree)}
        for d in list(dirs):
            while d:
                dirs.add(d)
                d = os.path.dirname(d)
        for path in sorted({""} | dirs | set(files_of(tree))):
            full = os.path.join(tree, path) if path else tree
            entry = tarfile.TarInfo(os.path.join(name, path).rstrip("/"))
            entry.mtime, entry.uname, entry.gname = WHEN, "root", "root"
            entry.mode = os.stat(full).st_mode & 0o777
            if os.path.isdir(full):
                entry.type = tarfile.DIRTYPE
                archive.addfile(entry)
            else:
                data = read(full)
                entry.size = len(data)
                archive.addfile(entry, io.BytesIO(data))
    with open(out, "wb") as f:
        f.write(lzma.compress(raw.getvalue(), preset=6))


def newest_glibc(tree):
    """The newest version of the C library that an executable asks for."""
    top = (2, 0)
    for name in os.listdir(os.path.join(tree, "bin")):
        for a, b in re.findall(rb"\0GLIBC_(\d+)\.(\d+)", read(tree, "bin", name)):
            top = max(top, (int(a), int(b)))
    return "%d.%d" % top


def deb(tree, out):
    stage = out + ".stage"
    shutil.rmtree(stage, ignore_errors=True)
    shutil.copytree(tree, os.path.join(stage, "usr"))
    options = os.path.join(stage, "usr/share/freemix/service-options")
    put(stage, "etc/default/freemix", read(options))
    release = read(tree, MANIFEST).split(b" ")[2].decode()
    machine = subprocess.run(["dpkg", "--print-architecture"], capture_output=True, text=True, check=True).stdout.strip()
    size = sum(os.path.getsize(os.path.join(stage, p)) for p in files_of(stage)) // 1024
    put(stage, "DEBIAN/control", ("""Package: freemix
Version: %s
Architecture: %s
Section: video
Priority: optional
Maintainer: FreeMix <packages@freemix.invalid>
Installed-Size: %d
Depends: libc6 (>= %s), ffmpeg, tzdata, passwd, coreutils
Recommends: chromium, poppler-utils
Suggests: libreoffice-impress, pipewire
Description: live video production: switcher, mixer, titles, replay and streaming
 The FreeMix daemon with its helpers, its command line and a service for
 systemd. The desktop application Studio is for macOS only.
""" % (release, machine, size, newest_glibc(tree))).encode())
    put(stage, "DEBIAN/conffiles", b"/etc/default/freemix\n")
    sums = "".join("%s  %s\n" % (hashlib.md5(read(stage, p)).hexdigest(), p) for p in files_of(stage) if not p.startswith(("DEBIAN/", "etc/")))
    put(stage, "DEBIAN/md5sums", sums.encode())
    for name in ("postinst", "prerm", "postrm"):
        put(stage, "DEBIAN/" + name, read(HERE, "debian", name), 0o755)
    settle(stage)
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "-z6", "--build", stage, out], check=True,
                   env=dict(os.environ, SOURCE_DATE_EPOCH=str(WHEN)), stdout=subprocess.DEVNULL)
    shutil.rmtree(stage)


def mac():
    layout_rows = rows("macos/layout.tsv", 2)
    paths = [r[0] for r in layout_rows]
    if len(set(paths)) != len(paths):
        stop("a path stands twice in the macOS layout")
    held = {p.rsplit("/", 1)[1] for p in paths if p.startswith("Contents/MacOS/")}
    if held != set(programs("macos")):
        stop("the macOS layout and programs.tsv differ: %s" % sorted(held ^ set(programs("macos"))))
    for path, source in layout_rows:
        if not path.startswith("Contents/") or ".." in path:
            stop("wrong place %s" % path)
        if source not in ("program", "studio-bundle") and not os.path.isfile(os.path.join(ROOT, source)):
            stop("%s: there is no %s" % (path, source))
    agent = plistlib.loads(read(HERE, "macos/com.freemix.daemon.plist"))
    if agent["Label"] + ".plist" != "com.freemix.daemon.plist" or agent["KeepAlive"] != {"SuccessfulExit": False}:
        stop("the launch agent has another name or restarts after a stop on purpose")
    command = agent["ProgramArguments"][2]
    inside = re.search(r'"/Applications/FreeMix Studio\.app/([^"]+)"', command)
    if not inside or inside.group(1) not in paths:
        stop("the launch agent starts a file that the app does not hold")
    wanted = re.search(r"--native-media.*", read(HERE, "systemd/default").decode()).group(0).rstrip('"')
    if not command.endswith(wanted):
        stop("the launch agent and the services have other options")
    print("macOS data: %d places, launch agent %s" % (len(paths), agent["Label"]))


if __name__ == "__main__":
    calls = {"layout": (layout, 3), "tar": (tar, 3), "deb": (deb, 2), "mac": (mac, 0)}
    if len(sys.argv) < 2 or sys.argv[1] not in calls or len(sys.argv) != 2 + calls[sys.argv[1]][1]:
        sys.exit(__doc__)
    calls[sys.argv[1]][0](*sys.argv[2:])
