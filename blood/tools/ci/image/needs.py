"""Compares the image with what the scripts ask for: python3 needs.py BLOOD_DIR

Every Debian package that a script in tools/e2e asks for (present.sh), and every name in the `packages` cells of MANIFEST.tsv, must be
installed here. `peer:NAME` in such a cell is no Debian package: tools/ci/peers.sh fetches it. Every peer that a script asks for must be
named so in its row, and no other. Exit 1 names what is missing."""
import glob
import os
import re
import subprocess
import sys

ALIAS = {"baresip": "baresip-core", "firefox": "firefox-esr", "gstreamer1.0": "gstreamer1.0-tools", "linphone": "linphone-cli", "mariadb": "mariadb-server-core",
         "webkitgtk": "webkitgtk-webdriver"}
# In scripts: names for the inside of another system, or an older name with its successor beside it.
ELSEWHERE = {"chromium-browser", "libasound2", "python3-opencolorio", "systemd-sysv"}
CALLS = re.compile(r"(?:^|[\s;{&|])(?:apt-get\b[^|;&}\n]*?\sinstall|lacks_packages|want_packages|install_desktop|add_packages|wasm_packages|web_install\s+\S+)\s+([^|;&}>)'\n]*)")   # A list ends at a quote too: `sh -c 'a


def installed():
    out = subprocess.run(["dpkg-query", "-W", "-f", "${Package} ${db:Status-Status}\n"], capture_output=True, text=True, check=True).stdout
    return {l.split()[0] for l in out.splitlines() if l.endswith(" installed")}


def known_peers(tree):
    """What tools/ci/peers.sh can fetch: its recipes and the names in its table."""
    with open(os.path.join(tree, "tools/ci/peers.sh"), encoding="utf-8") as file:
        names = set(re.search(r'(?m)^RECIPES="([^"]+)"', file.read())[1].split())
    with open(os.path.join(tree, "tools/ci/peers.tsv"), encoding="utf-8") as file:
        return names | {line.split("\t")[0] for line in file if not line.startswith("#")}


def peers(tree):
    """{script: the peers it can ask for}: by itself, by the files it sources as far as it calls their functions, and by the scripts it runs."""
    texts, known = {}, known_peers(tree)
    for path in glob.glob(os.path.join(tree, "tools/e2e/*.sh")):
        with open(path, encoding="utf-8", errors="replace") as file:
            text = file.read().replace("\\\n", " ")
        texts[os.path.basename(path)] = "\n".join(l for l in text.split("\n") if not l.lstrip().startswith("#"))

    def one(name, seen):
        """The commands that a run of this script can reach, and those of the scripts it starts."""
        if name in seen or name not in texts:
            return set()
        seen = seen | {name}
        bodies, reached, sourced, todo = {}, "", set(), [name]
        while todo:
            at = todo.pop()
            if at in sourced or at not in texts or at == "present.sh":
                continue
            sourced.add(at)
            text = texts[at]
            for found in re.finditer(r"(?ms)^(\w+)\(\) \{(?:(.*?)^\}|([^\n]*)\}[ \t]*$)", re.sub(r"(?m)^(\w+\(\) \{[^\n]*\})[^\n]*$", r"\1", text)):
                bodies[found[1]] = found[2] or found[3] or ""
            top = re.sub(r"(?m)^\w+\(\) \{[^\n]*\}[^\n]*$", "", text)
            reached += "\n" + re.sub(r"(?ms)^\w+\(\) \{.*?^\}", "", top)
            todo += re.findall(r"(?:^|[\s;(])\.\s+(?:\./)?tools/e2e/(\w+\.sh)", text)
        called = set()
        while True:
            more = {f for f in bodies if f not in called and re.search(r"(?<![\w-])%s(?![\w-])" % f, reached)}
            if not more:
                break
            called |= more
            reached += "".join("\n" + bodies[f] for f in more)
        values = {}
        for key, value in re.findall(r"(?:^|[\s;])([A-Z_]+)=(?:\$\{\w+:-)?([\w.-]+)", reached):
            values.setdefault(key, value)
        out = set()
        for word in re.findall(r"""(?:want|has|lacks)_peer\s+["']?([^\s"';]+)|peer_file\s+["']?([^\s"';]+)""", reached):
            word = re.sub(r"\$\{?([A-Z_]+)\}?", lambda m: values.get(m[1], m[0]), word[0] or word[1])
            if "$" in word:
                continue   # an argument of a function; its callers name the peer
            fits = [k for k in known if word == k or word.startswith(k + "-")]
            out.add(max(fits, key=len) if fits else word)
        for other in re.findall(r"\bsh\s+(?:\./)?tools/e2e/(\w+\.sh)", reached):
            out |= one(other, seen)
        return out

    return {name: found for name in texts if (found := one(name, frozenset()))}


def wrong_rows(tree):
    """What MANIFEST.tsv says about peers and the scripts do not, or the other way round."""
    asked, known, out, rows = peers(tree), known_peers(tree), [], {}
    with open(os.path.join(tree, "tools/e2e/MANIFEST.tsv"), encoding="utf-8") as file:
        for line in file:
            cells = line.rstrip("\n").split("\t")
            if line.split()[:1] in (["#library"], ["#mac"]):
                rows.update({name: None for name in line.split()[1:]})
            elif not line.startswith("#") and len(cells) >= 7:
                rows.setdefault(cells[0].split(" ")[0], set()).update(c[5:] for c in cells[2].split(",") if c.startswith("peer:"))
    for name in sorted(set(asked) | {n for n, r in rows.items() if r}):
        row, wants = rows.get(name, set()), asked.get(name, set())
        if row is not None and row != wants:
            out.append("%s: MANIFEST.tsv names the peers %s, the script asks for %s" % (name, sorted(row), sorted(wants)))
        out += ["%s asks for %s, which tools/ci/peers.sh does not know" % (name, peer) for peer in sorted(wants - known)]
    unused = known - set().union(*asked.values())
    return out + ["no script asks for the peer " + peer for peer in sorted(unused)]


def main(tree):
    have, wanted, fetched, found = installed(), {}, set(), set()
    with open(os.path.join(tree, "tools/e2e/MANIFEST.tsv"), encoding="utf-8") as file:
        for line in file:
            cells = line.rstrip("\n").split("\t")
            if line.startswith("#") or len(cells) < 7 or cells[2] == "-":
                continue
            for name in cells[2].split(","):
                if name.startswith("peer:"):
                    fetched.add(name[5:])
                else:
                    wanted.setdefault(ALIAS.get(name, name), set()).add("MANIFEST.tsv: " + cells[0])
    for path in sorted(glob.glob(os.path.join(tree, "tools/e2e/*.sh"))):
        text = open(path, encoding="utf-8", errors="replace").read().replace("\\\n", " ")
        for line in text.split("\n"):
            if line.lstrip().startswith("#"):
                continue
            for call in CALLS.findall(line):
                found.add(path)
                for word in call.split():
                    if re.fullmatch(r"[a-z0-9][a-z0-9.+-]+", word) and word not in ELSEWHERE:
                        wanted.setdefault(word, set()).add(os.path.basename(path))
    if len(found) < 20:
        sys.exit("FAIL needs.py found lists of packages in %d scripts only: it no longer reads them" % len(found))
    missing = {n: w for n, w in wanted.items() if n not in have}
    for name in sorted(missing):
        print("FAIL the image lacks %s (%s)" % (name, ", ".join(sorted(missing[name])[:3])))
    wrong = wrong_rows(tree)
    for line in wrong:
        print("FAIL " + line)
    print("%d packages asked for by %d scripts and the manifest, %d missing" % (len(wanted), len(found), len(missing)))
    print("no Debian package, fetched by tools/ci/peers.sh: " + " ".join(sorted(fetched)))
    return 1 if missing or wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
