#!/usr/bin/env python3
"""Unpacks the root file system of a public container image, without a container program.

  pull_image.py REGISTRY/NAME:TAG FOLDER     such as docker.io/library/debian:bookworm, or NAME@sha256:DIGEST for exactly that one

Every layer is compared with the SHA-256 that the image's manifest names. Needs root, so that
owners and modes are kept, and `tar`.
"""
import hashlib, json, os, re, subprocess, sys, tempfile, urllib.error, urllib.parse, urllib.request

KINDS = ", ".join("application/vnd." + k for k in (
    "oci.image.index.v1+json", "docker.distribution.manifest.list.v2+json", "oci.image.manifest.v1+json", "docker.distribution.manifest.v2+json"))


class NoAuthOnRedirect(urllib.request.HTTPRedirectHandler):
    """The storage behind a registry refuses a request that still carries the registry's token."""
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        new = super().redirect_request(req, fp, code, msg, headers, newurl)
        if new is not None:
            new.headers.pop("Authorization", None)
        return new


OPENER = urllib.request.build_opener(NoAuthOnRedirect)


def main(image, folder):
    host, _, rest = image.partition("/")
    name, _, tag = rest.partition("@") if "@" in rest else rest.rpartition(":")
    if not re.fullmatch(r"[a-z0-9.-]+\.[a-z]+", host) or not name or not tag:
        sys.exit(__doc__)
    if host == "docker.io":
        host = "registry-1.docker.io"
    if os.listdir(folder):
        sys.exit("%s is not empty" % folder)
    token = [None]

    def ask(path, again=True):
        head = {"Accept": KINDS}
        if token[0]:
            head["Authorization"] = "Bearer " + token[0]
        try:
            return OPENER.open(urllib.request.Request("https://%s/v2/%s/%s" % (host, name, path), headers=head), timeout=120)
        except urllib.error.HTTPError as e:
            if e.code != 401 or not again:
                raise
            words = dict(re.findall(r'(\w+)="([^"]*)"', e.headers["WWW-Authenticate"]))
            query = urllib.parse.urlencode({"service": words.get("service", ""), "scope": "repository:%s:pull" % name})
            answer = json.load(OPENER.open(words["realm"] + "?" + query, timeout=60))
            token[0] = answer.get("token") or answer["access_token"]
            return ask(path, False)

    def manifest(which):
        """What a digest names is compared with it."""
        with ask("manifests/" + which) as body:
            text = body.read()
        if which.startswith("sha256:") and hashlib.sha256(text).hexdigest() != which[7:]:
            sys.exit("the registry gave another manifest than " + which)
        return json.loads(text)

    found = manifest(tag)
    if "manifests" in found:
        mine = {"aarch64": "arm64"}.get(os.uname().machine, "amd64")
        fits = [m for m in found["manifests"] if m["platform"]["architecture"] == mine and m["platform"]["os"] == "linux"]
        if not fits:
            sys.exit("%s has no image for %s" % (image, mine))
        found = manifest(fits[0]["digest"])
    for layer in found["layers"]:
        with tempfile.NamedTemporaryFile(dir=os.path.dirname(os.path.abspath(folder))) as out:
            digest = hashlib.sha256()
            with ask("blobs/" + layer["digest"]) as body:
                while True:
                    part = body.read(1 << 20)
                    if not part:
                        break
                    digest.update(part)
                    out.write(part)
            out.flush()
            if "sha256:" + digest.hexdigest() != layer["digest"]:
                sys.exit("a layer of %s is damaged" % image)
            listed = subprocess.run(["tar", "-tf", out.name], capture_output=True, text=True, check=True).stdout.splitlines()
            # A layer marks what it takes away from the ones below with `.wh.NAME`.
            for path in listed:
                base = os.path.basename(path)
                if base.startswith(".wh.") and ".." not in path.split("/"):
                    where = os.path.join(folder, os.path.dirname(path))
                    subprocess.run(["rm", "-rf", "--", where if base == ".wh..wh..opq" else os.path.join(where, base[4:])], check=True)
                    if base == ".wh..wh..opq":
                        os.makedirs(where, exist_ok=True)
            subprocess.run(["tar", "-xf", out.name, "-C", folder, "--numeric-owner", "--exclude=.wh.*", "--exclude=dev/*"], check=True)
    if not os.path.isdir(os.path.join(folder, "etc")):
        sys.exit("%s holds no root file system" % image)
    os.makedirs(os.path.join(folder, "dev"), exist_ok=True)
    print("%s: %d layers" % (image, len(found["layers"])))


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    main(*sys.argv[1:])
