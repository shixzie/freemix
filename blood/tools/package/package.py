#!/usr/bin/env python3
"""Puts built executables into a release: a folder, a .tar.xz, a .deb and a .rpm.

  package.py layout BIN OUT PREFIX   the files of a release under OUT, with units for PREFIX;
                                     BIN is what build.sh made
  package.py tar TREE OUT.tar.xz NAME
  package.py deb TREE OUT.deb        needs dpkg-deb
  package.py rpm TREE OUT.rpm        needs rpmbuild
  package.py app BIN APP             adds to APP, made by `freemix-verify studio-bundle`, what else
                                     macos/layout.tsv lists
  package.py sums DIR                writes DIR/SHA256SUMS for the files directly in DIR
  package.py glibc [--dev] PROGRAM...  refuses programs that need a newer glibc than release.blood
                                     promises; --dev: packed relocations, as a build without
                                     build.sh has them, are no finding
  package.py rights                  for macos/sign.sh: programs of the app and their rights
  package.py mac                     checks the data for the macOS app; builds nothing

The same input gives the same bytes: entries are sorted, belong to root and carry
SOURCE_DATE_EPOCH, or else a fixed time. Run it from blood/. It writes nothing but OUT.
"""
import hashlib, io, json, lzma, os, plistlib, re, shutil, struct, subprocess, sys, tarfile
from pathlib import Path

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
WHEN = int(os.environ.get("SOURCE_DATE_EPOCH", "1766534400"))
MANIFEST = "share/freemix/manifest.tsv"
BILL = "share/doc/freemix/freemix.spdx.json"
UPGRADE = "The show that is on goes on with the old programs until you restart it. When no show is on: systemctl restart freemix"


def stop(text):
    sys.exit("package.py: " + text)


def rows(path, cells):
    out = []
    for line in Path(HERE, path).read_text(encoding="utf-8").splitlines():
        if line.strip() and not line.startswith("#"):
            row = line.rstrip("\n").split("\t")
            if len(row) != cells:
                stop("%s: wrong line %r" % (path, line))
            out.append(row)
    return out


def wanted(kind, level):
    """What a package recommends or suggests: programs that FreeMix starts, and the packages of the libraries it opens by name."""
    out = {"Recommends": ["chromium", "poppler-utils"], "Suggests": ["libreoffice-impress", "pipewire"]}[level]
    for _, deb, rpm, said, _ in rows("libraries.tsv", 5):
        name = {"deb": deb, "rpm": rpm}[kind]
        if said == level and name not in out:
            out.append(name)
    return ", ".join(out)


def beside(entry):
    """Whether this entry is one more `main` in the package of another program: its namespace heads a file there."""
    head = "namespace " + entry.removesuffix(".main") + "\n"
    for path in Path(ROOT, "apps").glob("*/*.blood"):
        with open(path, encoding="utf-8") as file:
            if file.readline() == head and "\npub fn main(" in file.read():
                return True
    return False


def programs(system):
    """The names of a release, compared with the apps of this tree."""
    all_rows = rows("programs.tsv", 4)
    # CI may need a probe's entry symbol. Check every listed probe against
    # its manifest, but never include one in a release.
    listed = set()
    for name, _, linux, macos in all_rows:
        if name in listed:
            stop("duplicate program: " + name)
        listed.add(name)
        if name.endswith("-probe") and (linux, macos) != ("-", "-"):
            stop("probe in release: " + name)
    apps = set()
    for app in os.listdir(os.path.join(ROOT, "apps")):
        manifest = os.path.join(ROOT, "apps", app, "package.blood")
        if (app.endswith("-probe") and app not in listed) or not os.path.exists(manifest):
            continue
        entry = re.search(r'entry: "([^"]+)"', Path(manifest).read_text(encoding="utf-8"))
        apps.add((app, entry.group(1) if entry else "-"))
    for name, entry, _, _ in all_rows:
        if name.endswith("-probe") and not os.path.exists(os.path.join(ROOT, "apps", name)) and beside(entry):
            apps.add((name, entry))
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

    newest_glibc(out)
    tools_list = os.path.join(bin_dir, "build-tools.tsv")
    if not os.path.isfile(tools_list):
        stop("%s is missing: build the programs with tools/package/build.sh" % tools_list)
    tools = [line.split("\t") for line in open(tools_list, encoding="utf-8").read().splitlines()]
    release = say("--version").decode().split()[1]
    if not re.fullmatch(r"\d+\.\d+\.\d+", release):
        stop("no release number: %r" % release)
    put(out, "lib/freemix/start", read(HERE, "start").replace(b"@GLIBC@", promised()[0].encode()), 0o755)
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
        put(out, "share/doc/freemix/" + name, read(HERE, name).replace(b"@GLIBC@", promised()[0].encode()).replace(b"@KERNEL@", promised()[1].encode()))
    for name in sorted(os.listdir(os.path.join(HERE, "licenses"))):
        put(out, "share/doc/freemix/licenses/" + name, read(HERE, "licenses", name))
    for name in sorted(os.listdir(os.path.join(ROOT, "vendor"))):
        if not name.startswith("."):
            put(out, "share/doc/freemix/licenses/" + name + ".txt", read(ROOT, "vendor", name, "LICENSE"))
    put(out, BILL, bill(release, out, names, tools))
    lines = ["# FreeMix %s for linux-%s: SHA-256, bytes, mode, path. This file itself is not in it." % (release, os.uname().machine)]
    total = 0
    for path in files_of(out):
        data = read(out, path)
        total += len(data)
        lines.append("%s\t%d\t%o\t%s" % (hashlib.sha256(data).hexdigest(), len(data), os.stat(os.path.join(out, path)).st_mode & 0o777, path))
    put(out, MANIFEST, ("\n".join(lines) + "\n").encode())
    settle(out)
    print("FreeMix %s: %d files, %d bytes" % (release, len(lines), total))


def locked():
    """The toolchain packages in package.lock, which `blood pkg lock` writes."""
    text = open(os.path.join(ROOT, "package.lock"), encoding="utf-8").read()
    found = []
    for part in re.findall(r"LockedDep \{(.*?)\n    \}", text, re.S):
        row = dict(re.findall(r'(\w+): "([^"]*)"', part))
        if not {"name", "version", "url", "commit", "hash", "path"} <= set(row) or not row["hash"].startswith("blake3:"):
            stop("package.lock: an entry lacks its origin: %r" % part)
        row["test_only"] = "test_only: true" in part
        row["needs"] = re.findall(r'"([^"]+)"', (re.search(r"\bdeps: \[([^\]]*)\]", part) or ["", ""])[1])
        found.append(row)
    if not found or len(found) != text.count("LockedDep {"):
        stop("package.lock cannot be read")
    if len({(r["url"], r["commit"]) for r in found}) != 1:
        stop("package.lock names more than one source: say in bill() what licence the new one has")
    return found


def bill(release, tree, names, tools):
    """The software bill of materials, SPDX 2.3: what is in the programs, from where, under which licence."""
    deps = locked()
    origin = deps[0]
    # Lock entries without a ref came along with others; all are of one commit.
    tag = next(d["ref"] for d in deps if "ref" in d).rsplit("/v", 1)[1]
    when = subprocess.run(["date", "-u", "-d", "@%d" % WHEN, "+%Y-%m-%dT%H:%M:%SZ"], capture_output=True, text=True, check=True).stdout.strip()
    safe = lambda text: re.sub(r"[^A-Za-z0-9.-]", "-", text)
    place = "git+%s@%s" % (origin["url"], origin["commit"])
    packages = [{
        "SPDXID": "SPDXRef-FreeMix", "name": "freemix", "versionInfo": release, "downloadLocation": "NOASSERTION", "filesAnalyzed": False,
        "licenseConcluded": "MIT OR Apache-2.0", "licenseDeclared": "MIT OR Apache-2.0", "copyrightText": "NOASSERTION", "primaryPackagePurpose": "APPLICATION",
    }, {
        "SPDXID": "SPDXRef-Blood", "name": "blood", "versionInfo": tag, "downloadLocation": place, "filesAnalyzed": False,
        "licenseConcluded": "NOASSERTION", "licenseDeclared": "MIT", "copyrightText": "NOASSERTION",
        "comment": "The compiler, its runtime and its standard library. What they include from others is in licenses/blood-third-party.md and licenses/unicode.txt.",
    }]
    links = [("SPDXRef-DOCUMENT", "DESCRIBES", "SPDXRef-FreeMix"), ("SPDXRef-Blood", "BUILD_TOOL_OF", "SPDXRef-FreeMix"), ("SPDXRef-FreeMix", "DEPENDS_ON", "SPDXRef-Blood")]
    for name, said in tools:
        if name == "blood":
            if not said.startswith("blood %s " % tag):
                stop("the programs were built with %s, but package.lock has the packages of %s" % (said, tag))
            packages[1]["comment"] += " Built with: " + said
            continue
        packages.append({"SPDXID": "SPDXRef-Tool-" + name, "name": name, "versionInfo": said, "downloadLocation": "NOASSERTION", "filesAnalyzed": False,
                         "licenseConcluded": "NOASSERTION", "licenseDeclared": "Apache-2.0 WITH LLVM-exception", "copyrightText": "NOASSERTION",
                         "comment": "Another version may give other bytes."})
        links.append(("SPDXRef-Tool-" + name, "BUILD_TOOL_OF", "SPDXRef-FreeMix"))
    for d in deps:
        ident = "SPDXRef-Blood-" + safe(d["name"])
        packages.append({
            "SPDXID": ident, "name": d["name"], "versionInfo": d["version"], "downloadLocation": place + "#" + d["path"], "filesAnalyzed": False,
            "licenseConcluded": "NOASSERTION", "licenseDeclared": "MIT", "copyrightText": "NOASSERTION",
            "checksums": [{"algorithm": "BLAKE3", "checksumValue": d["hash"].split(":")[1]}],
            "comment": "A package of the Blood toolchain %s, by its commit; see licenses/blood-third-party.md." % tag + (
                " Its makers call it early, unaudited and not for production." if d["name"] in ("http", "tls", "tls.io") else ""),
        })
        links.append((ident, "TEST_DEPENDENCY_OF" if d["test_only"] else "DEPENDENCY_OF", "SPDXRef-FreeMix"))
        links += [("SPDXRef-Blood-" + safe(d["name"]), "DEPENDS_ON", "SPDXRef-Blood-" + safe(n)) for n in d["needs"]]
    for name in sorted(os.listdir(os.path.join(ROOT, "vendor"))):
        if name.startswith("."):
            continue
        note = open(os.path.join(ROOT, "vendor", name, "UPSTREAM"), encoding="utf-8").read()
        fact = lambda key: re.search(r"^%s +(\S+)" % key, note, re.M).group(1).rstrip(",")
        ident = "SPDXRef-Vendored-" + safe(name)
        packages.append({
            "SPDXID": ident, "name": name, "versionInfo": fact("commit"), "downloadLocation": "git+%s@%s" % (fact("repository"), fact("commit")), "filesAnalyzed": False,
            "licenseConcluded": "NOASSERTION", "licenseDeclared": fact("licence"), "copyrightText": "NOASSERTION",
            "comment": "Its source is in vendor/%s, with our changes in its patches folder; see licenses/%s.txt." % (name, name),
        })
        links.append((ident, "DEPENDENCY_OF", "SPDXRef-FreeMix"))
    # Started as programs of their own. The system brings them, under its own versions and licences.
    for name in ("ffmpeg", "chromium", "libreoffice", "poppler-utils", "pipewire"):
        packages.append({"SPDXID": "SPDXRef-System-" + name, "name": name, "downloadLocation": "NOASSERTION", "filesAnalyzed": False, "licenseConcluded": "NOASSERTION",
                         "licenseDeclared": "NOASSERTION", "copyrightText": "NOASSERTION", "comment": "Not part of this release: a program of the system, which FreeMix starts."})
        links.append(("SPDXRef-System-" + name, "RUNTIME_DEPENDENCY_OF" if name == "ffmpeg" else "OPTIONAL_DEPENDENCY_OF", "SPDXRef-FreeMix"))
    files, whole = [], hashlib.sha256()
    for name in names:
        data = read(tree, "bin", name)
        whole.update(hashlib.sha256(data).digest())
        files.append({"SPDXID": "SPDXRef-File-" + name, "fileName": "./bin/" + name, "fileTypes": ["BINARY"], "licenseConcluded": "NOASSERTION", "copyrightText": "NOASSERTION",
                      "checksums": [{"algorithm": "SHA1", "checksumValue": hashlib.sha1(data).hexdigest()}, {"algorithm": "SHA256", "checksumValue": hashlib.sha256(data).hexdigest()}]})
        links.append(("SPDXRef-FreeMix", "CONTAINS", "SPDXRef-File-" + name))
    out = {
        "spdxVersion": "SPDX-2.3", "dataLicense": "CC0-1.0", "SPDXID": "SPDXRef-DOCUMENT", "name": "freemix-" + release,
        # The namespace has to be a URI of its own for each document; the reserved name says that nothing is served there.
        "documentNamespace": "https://freemix.invalid/spdx/%s-%s" % (release, whole.hexdigest()[:32]),
        "creationInfo": {"created": when, "creators": ["Tool: freemix-package.py-" + release]},
        "packages": packages, "files": files,
        "relationships": [{"spdxElementId": a, "relationshipType": kind, "relatedSpdxElement": b} for a, kind, b in links],
    }
    return (json.dumps(out, indent=1, sort_keys=True) + "\n").encode()


def sums(folder):
    names = sorted(n for n in os.listdir(folder) if n != "SHA256SUMS" and os.path.isfile(os.path.join(folder, n)))
    if not names:
        stop("%s holds no files" % folder)
    text = "".join("%s  %s\n" % (hashlib.sha256(read(folder, n)).hexdigest(), n) for n in names)
    put(folder, "SHA256SUMS", text.encode())
    print("SHA256SUMS: %d files" % len(names))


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


def promised():
    """The oldest C library and kernel, as the programs state them."""
    text = Path(ROOT, "pkgs/install/release.blood").read_text(encoding="utf-8")
    glibc = re.search(r'^pub const OLDEST_GLIBC: str = "(\d+\.\d+)"', text, re.M)
    kernel = re.search(r"^pub const OLDEST_KERNEL: \(u64, u64\) = \((\d+), (\d+)\)", text, re.M)
    if not glibc or not kernel:
        stop("pkgs/install/release.blood does not name the oldest systems")
    return glibc[1], kernel[1] + "." + kernel[2]


def asked_of_glibc(data, name):
    """(version, symbol, library) for each version of glibc that the dynamic loader will look for. The symbol is "" where none carries the version,
    as with the marks (GLIBC_ABI_...) that a linker sets. Read from the program itself: neither binutils nor the glibc of this machine has a part in it."""
    if data[:6] != b"\x7fELF\x02\x01":
        stop("%s is no 64-bit little-endian Linux program" % name)

    def text(part, at):
        start = part[4] + at
        return data[start:data.index(b"\0", start)].decode("ascii", "replace")

    try:
        table = struct.unpack_from("<Q", data, 0x28)[0]
        size, count = struct.unpack_from("<HH", data, 0x3A)
        # name, type, flags, address, offset, size, link, info, alignment, size of an entry
        parts = [struct.unpack_from("<IIQQQQIIQQ", data, table + n * size) for n in range(count)]
        if not parts:
            stop("%s has no section table, so nothing shows which glibc it needs" % name)
        kinds = {part[1]: part for part in parts}
        symbols, marks, needed = kinds.get(11), kinds.get(0x6FFFFFFF), kinds.get(0x6FFFFFFE)   # .dynsym, .gnu.version, .gnu.version_r
        versions, carried = {}, {}
        at = needed[4] if needed else 0
        for _ in range(needed[7] if needed else 0):
            held, library, first, step = struct.unpack_from("<HIII", data, at + 2)
            entry = at + first
            for _ in range(held):
                index, version, following = struct.unpack_from("<HII", data, entry + 6)
                versions[index] = (text(parts[needed[6]], version), text(parts[needed[6]], library))
                entry += following
            at += step
        for n in range(symbols[5] // 24 if symbols and marks else 0):
            index = struct.unpack_from("<H", data, marks[4] + 2 * n)[0] & 0x7FFF
            symbol = struct.unpack_from("<I", data, symbols[4] + 24 * n)[0]
            carried.setdefault(index, []).append(text(parts[symbols[6]], symbol))
    except (struct.error, IndexError, ValueError):
        stop("%s has a broken section table, so nothing shows which glibc it needs" % name)
    return [(version, symbol, library) for index, (version, library) in sorted(versions.items()) if version.startswith("GLIBC_")
            for symbol in sorted(carried.get(index, [""]))]


# Where a symbol comes from, for those that a FreeMix program has brought in or can bring in unseen.
SOURCES = {
    "fmod": "It is `%` on f64 in Blood: use freemix.types.float_rem, or in vendor/psychoscript the engine's own remainder",
    "fmodf": "It is `%` on f32 in Blood: use freemix.types.float_rem",
    "__isoc23_": "It is in C code that was compiled with the headers of glibc 2.38 or newer",
}


def too_new(data, name, packed):
    """One line for each thing that the program asks for and the oldest promised glibc has not. `packed`: packed relocations are no finding."""
    said, lines, asked = promised()[0], [], asked_of_glibc(data, name)
    if not asked:
        return ["%s names no version of glibc, so nothing shows which one it needs" % name]
    for version, symbol, library in asked:
        number = re.fullmatch(r"GLIBC_(\d+)\.(\d+)(\.\d+)?", version)
        if version == "GLIBC_ABI_DT_RELR":
            if not packed:
                lines.append("%s was linked with packed relocations, for glibc 2.36 and newer: build it with tools/package/build.sh" % name)
        elif not number:
            lines.append("%s asks for %s of %s, which no glibc %s promises" % (name, version, library, said))
        elif (int(number[1]), int(number[2])) > tuple(map(int, said.split("."))):
            source = next((". " + why for start, why in SOURCES.items() if symbol == start or start.endswith("_") and symbol.startswith(start)), "")
            lines.append("%s needs glibc %s.%s for %s of %s, but pkgs/install/release.blood promises %s%s"
                         % (name, number[1], number[2], symbol or "something without a name", library, said, source))
    return lines


def newest_glibc(tree):
    """The oldest C library that is promised, once no executable is found to ask for a newer one."""
    lines = []
    for name in sorted(os.listdir(os.path.join(tree, "bin"))):
        lines += too_new(read(tree, "bin", name), name, False)
    if lines:
        stop("\n".join(lines))
    return promised()[0]


def glibc(*words):
    """The same question about programs that were just built, wherever they lie."""
    dev = words[0] == "--dev"
    lines = []
    for path in words[1:] if dev else words:
        name = os.path.basename(path)
        found = too_new(read(path), name, dev)
        lines += found
        if not found:
            print("%s: nothing newer than glibc %s" % (name, promised()[0]))
    # The linker takes the newest version of a symbol that it finds, so the same source can ask for more elsewhere.
    print("Judged on %s. The same source, built where glibc is newer, can ask for more." % own_glibc())
    if lines:
        stop("\n".join(lines))


def own_glibc():
    try:
        return os.confstr("CS_GNU_LIBC_VERSION") or "a system without glibc"
    except (AttributeError, ValueError):
        return "a system without glibc"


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
Recommends: %s
Suggests: %s
Description: live video production: switcher, mixer, titles, replay and streaming
 The FreeMix daemon with its helpers, its command line and a service for
 systemd. The desktop application Studio is for macOS only.
""" % (release, machine, size, newest_glibc(tree), wanted("deb", "Recommends"), wanted("deb", "Suggests"))).encode())
    put(stage, "DEBIAN/conffiles", b"/etc/default/freemix\n")
    sums = "".join("%s  %s\n" % (hashlib.md5(read(stage, p)).hexdigest(), p) for p in files_of(stage) if not p.startswith(("DEBIAN/", "etc/")))
    put(stage, "DEBIAN/md5sums", sums.encode())
    for name in ("postinst", "prerm", "postrm"):
        put(stage, "DEBIAN/" + name, read(HERE, "debian", name).replace(b"@UPGRADE@", UPGRADE.encode()), 0o755)
    settle(stage)
    subprocess.run(["dpkg-deb", "--root-owner-group", "-Zxz", "-z6", "--build", stage, out], check=True,
                   env=dict(os.environ, SOURCE_DATE_EPOCH=str(WHEN)), stdout=subprocess.DEVNULL)
    shutil.rmtree(stage)


def rpm(tree, out):
    """The same files as the .deb. The scripts do the same; rpm knows no purge."""
    if shutil.which("rpmbuild") is None:
        stop("needs rpmbuild, from the system's package rpm or rpm-build")
    out = os.path.abspath(out)
    work = out + ".stage"
    shutil.rmtree(work, ignore_errors=True)
    stage = os.path.join(work, "root")
    shutil.copytree(tree, os.path.join(stage, "usr"))
    put(stage, "etc/sysconfig/freemix", read(stage, "usr/share/freemix/service-options"))
    # Fedora keeps completions elsewhere.
    for old, new in (("zsh/vendor-completions", "zsh/site-functions"),):
        os.renames(os.path.join(stage, "usr/share", old), os.path.join(stage, "usr/share", new))
    guide = os.path.join(stage, "usr/share/doc/freemix/INSTALL.md")
    put(stage, "usr/share/doc/freemix/INSTALL.md", read(guide).replace(b"/etc/default/freemix", b"/etc/sysconfig/freemix"))
    unit = os.path.join(stage, "usr/lib/systemd/system/freemix.service")
    text = read(unit)
    if text.count(b"/etc/default/freemix") != 1:
        stop("the unit names its options in another way")
    put(stage, "usr/lib/systemd/system/freemix.service", text.replace(b"/etc/default/freemix", b"/etc/sysconfig/freemix"))
    # doctor compares with this list, so it has the files as they are here.
    lines = []
    for line in read(stage, "usr", MANIFEST).decode().splitlines():
        if line and not line.startswith("#"):
            _, _, mode, path = line.split("\t")
            path = path.replace("zsh/vendor-completions", "zsh/site-functions")
            data = read(stage, "usr", path)
            line = "\t".join((hashlib.sha256(data).hexdigest(), str(len(data)), mode, path))
        lines.append(line)
    put(stage, "usr/" + MANIFEST, ("\n".join(lines) + "\n").encode())
    settle(stage)
    release = read(tree, MANIFEST).split(b" ")[2].decode()
    paths = []
    for path in files_of(stage):
        mark = "%config(noreplace) " if path.startswith("etc/") else "%doc " if path.startswith(("usr/share/doc/", "usr/share/man/")) else ""
        paths.append('%s"/%s"' % (mark, path))
    own = sorted({"/".join(p.split("/")[:n]) for p in files_of(stage) for n in range(3, p.count("/") + 1)
                  if p.startswith(("usr/share/freemix/", "usr/share/doc/freemix/", "usr/lib/freemix/"))} - {"usr/share/doc"})
    paths += ['%%dir "/%s"' % d for d in own]
    scripts = {n: read(HERE, "rpm", n).decode().replace("@UPGRADE@", UPGRADE) for n in ("pre", "post", "preun", "postun")}
    spec = """Name: freemix
Version: %s
Release: 1
Summary: Live video production: switcher, mixer, titles, replay and streaming
License: MIT OR Apache-2.0
Packager: FreeMix <packages@freemix.invalid>
AutoReqProv: no
Requires: libc.so.6(GLIBC_%s)(64bit)
Requires: /usr/bin/ffmpeg, /usr/bin/ffprobe, tzdata, coreutils
Requires(pre): shadow-utils
Recommends: %s
Suggests: %s
%%description
The FreeMix daemon with its helpers, its command line and a service for
systemd. The desktop application Studio is for macOS only.
%%pre
%s
%%post
%s
%%preun
%s
%%postun
%s
%%files
%%defattr(-,root,root,-)
%s
""" % (release, newest_glibc(tree), wanted("rpm", "Recommends"), wanted("rpm", "Suggests"), scripts["pre"], scripts["post"], scripts["preun"], scripts["postun"], "\n".join(paths))
    put(work, "freemix.spec", spec.encode())
    flags = {
        "_topdir": work, "_rpmdir": work, "_dbpath": os.path.join(work, "db"), "_buildhost": "freemix.invalid", "_build_id_links": "none", "debug_package": "%{nil}", "__os_install_post": "%{nil}",
        "use_source_date_epoch_as_buildtime": "1", "clamp_mtime_to_source_date_epoch": "1", "source_date_epoch_from_changelog": "0",
        "_binary_payload": "w6.xzdio", "_build_name_fmt": "made.rpm",
    }
    call = ["rpmbuild", "-bb", "--quiet", "--target", os.uname().machine + "-linux", "--buildroot", stage + ".copy"]
    for name, value in flags.items():
        call += ["--define", "%s %s" % (name, value)]
    # rpmbuild empties its own root first, so the files come from a copy.
    spec = spec.replace("%files\n", "%%install\nmkdir -p %%{buildroot}\ncp -a %s/. %%{buildroot}/\n%%files\n" % stage, 1)
    put(work, "freemix.spec", spec.encode())
    run = subprocess.run([*call, os.path.join(work, "freemix.spec")], capture_output=True, text=True, env=dict(os.environ, SOURCE_DATE_EPOCH=str(WHEN), LC_ALL="C"))
    if run.returncode or not os.path.exists(os.path.join(work, "made.rpm")):
        stop("rpmbuild: " + run.stderr[-2000:])
    os.replace(os.path.join(work, "made.rpm"), out)
    shutil.rmtree(work)


def app(bin_dir, bundle):
    """What studio-bundle made stays as it is; everything else of the layout is added."""
    made = [r for r in rows("macos/layout.tsv", 2)]
    there = {p for p, _ in made if os.path.lexists(os.path.join(bundle, p))}
    first = {"Contents/Info.plist", "Contents/MacOS/freemix-studio", "Contents/MacOS/freemixd"}
    if there != first:
        stop("%s is not fresh from `freemix-verify studio-bundle`: it has %s" % (bundle, sorted(there) or "nothing"))
    for path, source in made:
        if path in first:
            continue
        data = read(bin_dir, path.rsplit("/", 1)[1]) if source == "program" else read(ROOT, source)
        if path == "Contents/Resources/start":
            data = data.replace(b"@GLIBC@", promised()[0].encode())
        run = source == "program" or path == "Contents/Resources/start"
        target = os.path.join(bundle, path)
        os.makedirs(os.path.dirname(target), mode=0o755, exist_ok=True)
        with open(target, "xb") as f:
            f.write(data)
        os.chmod(target, 0o755 if run else 0o644)
    print("%s: %d files" % (bundle, len(made)))


# Which rights each program is signed with; the others get none.
RIGHTS = {"freemix-studio": "studio", "freemixd": "capture", "freemix-capture-node": "capture", "freemix-plugin-host": "plugins"}


def rights():
    """For sign.sh: each program of the app beside the app's own, and its rights."""
    for name in programs("macos"):
        if name != "freemix-studio":
            print("%s\t%s" % (name, RIGHTS.get(name, "-")))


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
    for name, which in RIGHTS.items():
        have = plistlib.loads(read(HERE, "macos/entitlements/%s.plist" % which))
        if name not in held or not have or set(have.values()) != {True}:
            stop("the rights of %s" % name)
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
    calls = {"layout": (layout, 3), "tar": (tar, 3), "deb": (deb, 2), "rpm": (rpm, 2), "sums": (sums, 1), "app": (app, 2), "rights": (rights, 0), "mac": (mac, 0)}
    if sys.argv[1:2] == ["glibc"] and [a for a in sys.argv[2:] if a != "--dev"]:
        calls["glibc"] = (glibc, len(sys.argv) - 2)
    if len(sys.argv) < 2 or sys.argv[1] not in calls or len(sys.argv) != 2 + calls[sys.argv[1]][1]:
        sys.exit(__doc__)
    calls[sys.argv[1]][0](*sys.argv[2:])
