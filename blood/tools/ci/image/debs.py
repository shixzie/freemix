"""Puts the packages that apt wants into apt's folder:   apt-get install --print-uris -qq ... | python3 debs.py

apt chose them from the signed index of one day of snapshot.debian.org. That archive answers each file slowly, so the files come from Debian's
ordinary mirror, many at once, and from the dated archive when the mirror no longer has that version. Either way the checksum of the index decides."""
import concurrent.futures
import hashlib
import os
import re
import subprocess
import sys
import time
import urllib.parse
import urllib.request

FOLDER = "/var/cache/apt/archives"
LINE = re.compile(r"'([^']+)' (\S+) (\d+)(?: |$)")
DATED = re.compile(r"http://snapshot\.debian\.org/archive/(debian|debian-security)/[0-9TZ]+/")


def checksums():
    """The path in the archive -> SHA-256, from the indexes that apt has verified. (`--print-uris` tells only the MD5.)"""
    files = subprocess.run(["apt-get", "indextargets", "--format", "$(FILENAME)", "Created-By: Packages"], capture_output=True, text=True, check=True).stdout.split()
    found = {}
    for file in files:
        text = subprocess.run(["/usr/lib/apt/apt-helper", "cat-file", file], capture_output=True, text=True, check=True).stdout
        for part in text.split("\n\n"):
            cells = dict(l.split(": ", 1) for l in part.split("\n") if l.startswith(("Filename: ", "SHA256: ")))
            if len(cells) == 2:
                found[cells["Filename"]] = cells["SHA256"]
    return found


def fetch(line):
    url, name, size, digest = line
    trouble = ""
    for wait in (0, 0, 2, 5, 15, 40, 90):
        # The mirror first, once; then the dated archive, again and again.
        where = DATED.sub(r"http://deb.debian.org/\1/", url) if not trouble else url
        time.sleep(wait)
        try:
            with urllib.request.urlopen(where, timeout=60) as answer:
                body = answer.read()
            if len(body) != int(size) or hashlib.sha256(body).hexdigest() != digest:
                raise ValueError("%d bytes with another checksum" % len(body))
            with open(os.path.join(FOLDER, name), "wb") as file:
                file.write(body)
            return len(body), where.startswith("http://snapshot")
        except (OSError, ValueError) as error:
            trouble = "%s: %s" % (where, error)
    raise SystemExit("FAIL " + trouble)


def main():
    text = [l.strip() for l in sys.stdin if l.startswith("'")]
    lines = [LINE.match(l) for l in text]
    if not lines or not all(lines):
        raise SystemExit("FAIL a line of apt that I cannot read: " + next((t for t, l in zip(text, lines) if not l), "none at all"))
    begin, sums = time.time(), checksums()
    lines = [l.groups() + (sums[urllib.parse.unquote(DATED.sub("", l.group(1)))],) for l in lines]
    with concurrent.futures.ThreadPoolExecutor(24) as pool:
        got = list(pool.map(fetch, lines))
    print("%d packages, %.0f MB, %.0f s; %d of them from the dated archive" % (len(got), sum(g[0] for g in got) / 1e6, time.time() - begin, sum(g[1] for g in got)))


if __name__ == "__main__":
    main()
