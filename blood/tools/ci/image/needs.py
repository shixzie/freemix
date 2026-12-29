"""Compares the image with what the scripts ask for: python3 needs.py BLOOD_DIR

Every Debian package that a script in tools/e2e asks for (present.sh), and every name in the `packages` cells of MANIFEST.tsv, must be
installed here, or be listed below as something fetched. Exit 1 names what is missing."""
import glob
import os
import re
import subprocess
import sys

# Names in MANIFEST.tsv that are no Debian package. None: a script fetches a pinned archive while it runs, or tools/ci/peers.sh fetched it before.
FETCHED = {"axe-core", "companion-module-studiocoast-vmix", "dotnet", "ffmpeg-7.1", "ffmpeg-8.1", "ffmpeg-source", "interactive-shader-format", "libomtnet", "libvmx",
           "ltc-tools-source", "mediamtx", "mysql", "ruffle", "swfmill", "swftools", "timecode_tools"}
ALIAS = {"baresip": "baresip-core", "firefox": "firefox-esr", "gstreamer1.0": "gstreamer1.0-tools", "linphone": "linphone-cli", "mariadb": "mariadb-server-core",
         "node": "nodejs", "webkitgtk": "webkitgtk-webdriver"}
PIP = {"mido", "opentimelineio", "python3-pptx"}   # from /opt/fm/wheels
# In scripts: names for the inside of another system, or an older name with its successor beside it.
ELSEWHERE = {"chromium-browser", "libasound2", "python3-opencolorio", "systemd-sysv"}
CALLS = re.compile(r"(?:^|[\s;{&|])(?:apt-get\b[^|;&}\n]*?\sinstall|lacks_packages|want_packages|install_desktop|add_packages|wasm_packages|web_install\s+\S+)\s+([^|;&}>)'\n]*)")   # A list ends at a quote too: `sh -c 'apt-get install x' word`.


def installed():
    out = subprocess.run(["dpkg-query", "-W", "-f", "${Package} ${db:Status-Status}\n"], capture_output=True, text=True, check=True).stdout
    return {l.split()[0] for l in out.splitlines() if l.endswith(" installed")}


def main(tree):
    have, wanted, fetched, found = installed(), {}, set(), set()
    with open(os.path.join(tree, "tools/e2e/MANIFEST.tsv"), encoding="utf-8") as file:
        for line in file:
            cells = line.rstrip("\n").split("\t")
            if line.startswith("#") or len(cells) < 7 or cells[2] == "-":
                continue
            for name in cells[2].split(","):
                if name in FETCHED:
                    fetched.add(name)
                elif name not in PIP:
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
    print("%d packages asked for by %d scripts and the manifest, %d missing" % (len(wanted), len(found), len(missing)))
    print("no Debian package, fetched by a script or by tools/ci/peers.sh: " + " ".join(sorted(fetched)))
    return 1 if missing else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
