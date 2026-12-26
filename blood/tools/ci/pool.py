"""The change pipeline on a machine of the slots' pool that is running anyway: `fmci change --pool N`. Each step is a job of that machine's job server, so it
waits its turn like any other slot's; nothing is started or stopped. What a result means is decided by the same code as on a CI machine (onhost.py, plan.py)."""
import fcntl
import gzip
import hashlib
import io
import json
import os
import re
import subprocess
import tarfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request
from concurrent.futures import ThreadPoolExecutor

import onhost
import plan

SHARE = os.environ.get("FMCI_POOL") or os.path.join(os.environ.get("TMPDIR", "/tmp"), "opencode", "sbx")   # Holds pool, key, boat-N.id and boat-N.8792.
SLOT = "b%s-fmci"
KILLED = re.compile(r"an I/O fault|No space left on device")


class Lost(Exception):
    """The machine or its job server: nothing about the change."""


class Server:
    """The job server of pool machine `number`."""

    def __init__(self, number, on):
        self.cancelled = threading.Event()
        self.lock, self.active = threading.Lock(), set()

        def read(name):
            with open(os.path.join(SHARE, name), encoding="utf-8") as file:
                return file.read().strip()

        try:
            listed = [l.split()[0] for l in read("pool").splitlines() if re.match(r"\d+ ", l)]
            if number not in listed:
                raise plan.Wrong("machine %s is not in the pool (%s)" % (number, " ".join(listed)))
            self.key, self.machine, url = read("key"), read("boat-%s.id" % number), read("boat-%s.8792" % number)
        except OSError as error:
            raise plan.Wrong("no pool here (FMCI_POOL=%s): %s" % (SHARE, error)) from None
        # The key goes to our own machine's address and nowhere else, never without encryption.
        if not re.fullmatch(r"https://[a-z0-9-]+-8792\.on\.boat\.dev", url) or os.path.exists(os.path.join(SHARE, "stopped-" + number)):
            raise Lost("machine %s is stopped or has no address" % number)
        self.url, self.host, self.on = url, url[len("https://"):].partition("-8792.")[0], on
        self.opener = urllib.request.build_opener(type("Stay", (urllib.request.HTTPRedirectHandler,), dict(redirect_request=lambda *_: None)))

    def ask(self, path, data=None, headers=None, timeout=30):
        with self.opener.open(urllib.request.Request(self.url + path, data, dict(headers or {}, **{"X-Fm-Key": self.key})), timeout=timeout) as answer:
            return json.load(answer)

    def turn(self):
        """Waits while the job server is being restarted. The turn itself is the server's: its queue goes by order of arrival, and a run has one job in it."""
        until = time.time() + 3000
        while os.path.exists(os.path.join(SHARE, "drain.d", self.host)):
            if time.time() > until:
                raise Lost("the job server takes no jobs (drain.d)")
            self.pause(10)

    def pause(self, seconds=0):
        if self.cancelled.wait(seconds):
            raise Lost("pool run interrupted")

    def stop(self, name):
        try:
            self.ask("/stop?" + urllib.parse.urlencode(dict(job=name)), b"")
        except (OSError, ValueError):
            pass   # Best effort; the server also expires jobs nobody polls.

    def cancel(self):
        # Do not wait for a poll to return. A /stop can itself wait for
        # cleanup, so send all requests concurrently, outside the lock.
        with self.lock:
            self.cancelled.set()
            names = list(self.active)
        if names:
            with ThreadPoolExecutor(max_workers=len(names)) as stops:
                list(stops.map(self.stop, names))

    def job(self, body, digest, **query):
        """Sends one job and waits for its end. -> what the server says of it, and the seconds from sending to the end."""
        self.turn()
        self.pause()
        begin = time.time()
        try:
            name = self.ask("/run?" + urllib.parse.urlencode(query), body, {"X-Fm-Sha256": digest, "Content-Type": "application/octet-stream"}, 300)["job"]
        except (OSError, ValueError, KeyError) as error:
            raise Lost("the job was not taken: %s" % error) from None
        with self.lock:
            late = self.cancelled.is_set()
            if not late:
                self.active.add(name)
        if late:   # Interrupted during upload: only this worker knows the ID.
            self.stop(name)
            raise Lost("pool run interrupted")
        try:
            return self.poll(name), time.time() - begin
        except KeyboardInterrupt:
            self.cancel()
            raise
        finally:
            with self.lock:
                self.active.discard(name)

    def poll(self, name):
        misses = 0
        while True:
            self.pause()
            try:
                said, misses = self.ask("/job/" + name), 0
                if said["state"] == "done":
                    self.pause()
                    return said
            except (OSError, ValueError) as error:
                misses += 1
                if misses > 30 or isinstance(error, urllib.error.HTTPError) and error.code == 404:
                    raise Lost("the job is lost: the job server restarted or the machine went away (%s)" % error) from None
            self.pause(4)

    def inside(self, command, timeout=60):
        """A command in the container that all slots of the machine share."""
        return self.on(self.machine, "docker exec fm sh -c '%s'" % command, timeout)

    def log(self, slot, mode):
        """The whole output of the slot's last job of this kind; the server's answer has only 400 lines of it."""
        import base64
        self.pause()
        data, path = b"", "/root/ws/%s/last-%s.log" % (slot, mode)
        size = int(self.inside("gzip -9nc %s >%s.gz; stat -c %%s %s.gz" % (path, path, path)))
        while len(data) < size:
            self.pause()
            part = base64.b64decode(self.inside("tail -c +%d %s.gz | head -c 300000 | base64 -w0" % (len(data) + 1, path)))
            if not part:
                raise Lost("the log came incomplete")
            data += part
        return gzip.decompress(data)

    def facts(self, here):
        """What is on the machine, compared with the image that CI's own machines come from. A package of the image that is missing or older ends the run."""
        files = {n: open(os.path.join(here, "image", n), encoding="utf-8").read().splitlines() for n in ("packages.lock", "wheels.lock")}
        said = self.inside('cat /opt/fm/image-id; echo ==; dpkg-query -W -f "\\${Package}\\t\\${Architecture}\\t\\${Version}\\n" | sort; echo ==; cat /opt/fm/wheels.lock').split("==\n")
        there = set(said[1].splitlines())
        gone = [l.split("\t")[0] for l in files["packages.lock"] if l and l not in there]
        if gone:
            raise Lost("the machine lacks %d packages of the image, or has them in another version: %s" % (len(gone), ", ".join(gone[:8])))
        more, wheels = there - set(files["packages.lock"]), set(files["wheels.lock"]) - set(said[2].splitlines())
        return ["the machine is from image %s%s%s" % (said[0].strip(), "; Debian packages as in CI's image" + (", and %d more: %s" % (len(more), ", ".join(sorted(l.split("\t")[0] for l in more)[:8])) if more else ""),
                                                      "; other Python packages: " + ", ".join(sorted(l.split()[1] for l in wheels)) if wheels else "")]


def zstd(tar):
    return subprocess.run(["zstd", "-q", "-3", "-c"], input=tar, stdout=subprocess.PIPE, check=True).stdout


def with_base(tar, files, base):
    """The tar of the tree with the changed files as the base has them."""
    out, changed = io.BytesIO(), {"blood/" + f for f in files}
    with tarfile.open(fileobj=out, mode="w", format=tarfile.GNU_FORMAT) as new:
        for data, skip in ((tar, changed), (base, set())):
            with tarfile.open(fileobj=io.BytesIO(data)) as old:
                for member in old.getmembers():
                    if member.name not in skip:
                        new.addfile(member, old.extractfile(member) if member.isreg() else None)
    return out.getvalue()


class Run(onhost.Run):
    """The steps one after the other: a slot has one job at a time. Retries, comparison with the base and blocked steps are onhost's."""
    room = 0   # Nothing beside a running step.

    def __init__(self, folder, job, server, tar, base, version, say):
        self.dir, self.job, self.server, self.version, self.say = folder, job, server, version, say
        self.count, self.lock, self.lines, self.waited = 0, onhost.threading.Lock(), [], 0
        self.trees = {"": zstd(tar), "/base": zstd(with_base(tar, *base)) if base else None}
        self.server.inside("rm -rf /root/ws/%s/bin" % job["slot"])   # No program of an earlier tree may stand in for one that does not build.

    def cancel(self, workers):
        self.server.cancel()
        # Keep the slot locked until even in-flight uploads have returned
        # their job IDs and the workers have stopped them.
        for worker in workers:
            if worker.ident is not None:
                worker.join()

    def note(self, **line):
        with self.lock:
            self.lines.append(line)
        if line["event"] == "result":
            self.say(line)

    def attempt(self, step, number, argv, limit, where=""):
        self.count += 1
        if step["kind"] == "setup":   # The base tree: it is sent with its job.
            return dict(code=0, state="done")
        slot, query, mode = self.job["slot"] + where.replace("/", "-"), {}, step["kind"]
        if mode == "script":
            guard = step.get("program") == "freemixd"   # Its step is a line of shell; here the script alone is sent, and the program copied below.
            name = step["name"].partition(", ")[2] if guard else os.path.basename(step["argv"][1])
            if len(step["argv"]) > 2 and not guard:
                raise Lost("a script with arguments cannot be sent to a pool machine")
            query = dict(pkgs="tools/e2e/" + name)
        elif mode == "build":
            query = dict(pkgs=step["argv"][3], k=step["program"])
        elif mode == "test":
            names = [argv[n + 1] for n, a in enumerate(argv) if a == "-k"]
            query = dict(pkgs=",".join(step["members"]), k=";;".join(names))
            if any(a.startswith("--timeout=") for a in argv):
                query["late"] = onhost.LATE
        body = self.trees[where]
        said, seconds = self.server.job(body, hashlib.sha256(body).hexdigest(), slot=slot, mode=mode, blood=self.version or "", **query)
        self.waited += max(0, seconds - said["seconds"])
        if said["code"] == 99:
            raise Lost(said["output"][:400])
        if said.get("stop") or said["code"] == 130:
            # A job stopped in the queue may have no log of its own.
            raise Lost("job stopped: %s" % (said.get("stop") or said["output"][:400]))
        if self.version and said.get("blood") != self.version:
            raise Lost("the job ran with Blood %s, the tree wants %s" % (said.get("blood"), self.version))
        raw = self.server.log(slot, mode)
        if step.get("program") == "freemixd":   # The guard's daemon is the one that the scripts get.
            at = "/root/ws/" + slot
            self.server.inside("[ ! -x %s/scratch/freemixd ] || { mkdir -p %s/bin; cp %s/scratch/freemixd %s/bin/freemixd; }" % (at, at, at, at))
        log = "logs/%02d-%s-%d.log" % (self.count, re.sub(r"[^A-Za-z0-9_.-]+", "-", step["name"])[:60], number)
        with open(os.path.join(self.dir, log), "wb") as file:
            file.write(raw)
        code, late = said["code"], said["code"] == 124 and raw.rstrip().endswith(b"[timeout]") or said["seconds"] > limit
        result = onhost.judged(step, number, "timeout" if late else "done", code, said["seconds"], raw, log=log, peak_mib=said.get("peak_mib", 0))
        if code and not late and (code < 0 or code == 137 or KILLED.search(raw.decode("utf-8", "replace"))):
            result.update(state="infra", reason="killed, or its files went away, on a machine that others use too: " + result.get("reason", ""))
        return result


def held(runs, number, say):
    """One run at a time on a machine: a second one would change the first one's tree and programs."""
    os.makedirs(runs, exist_ok=True)
    file = open(os.path.join(runs, "pool-%s.lock" % number), "w", encoding="utf-8")
    try:
        fcntl.flock(file, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except OSError:
        say("another run judges on machine %s; waiting for it" % number)
        fcntl.flock(file, fcntl.LOCK_EX)
    return file
