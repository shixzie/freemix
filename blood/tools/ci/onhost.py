"""Runs the steps of one run on a build machine, each attempt in a container of its own.   python3 onhost.py RUN_DIR

RUN_DIR holds run.json and the tools of the run's own tree. Results are appended to RUN_DIR/results.jsonl, one line for each attempt; the last
line says "end". The compiler's database of a workspace stays in the volume fm-ws between runs, and so do its programs, except those of a change."""
import fcntl
import hashlib
import json
import os
import re
import subprocess
import sys
import threading
import time

# A machine is used again: no program that an earlier change built may stand in for one that this change does not build. Other slots keep theirs.
SETUP = r"""set -e
cd /root/ws; [ "$S" != change ] || rm -rf "$S/bin"
mkdir -p "$S/bin" "$S/blood"; rm -rf "$S/fresh"; mkdir "$S/fresh"
[ "$(gzip -dc /run-dir/tree.tgz | sha256sum | cut -d' ' -f1)" = "$TREE" ] || { echo "the tree arrived damaged"; exit 90; }
tar xzf /run-dir/tree.tgz --no-same-owner -C "$S/fresh"
rsync -a --delete --checksum --exclude .blood "$S/fresh/blood/" "$S/blood/"; rm -rf "$S/fresh"
cd "$S/blood"; rm -rf "$BLOOD_CACHE_DIR/v1/pkgs"; mkdir -p "$BLOOD_CACHE_DIR/v1"
[ ! -d "$BLOOD_CACHE_DIR/objs" ] || BLOOD_CACHE_MAX_GB=8 blood cache prune   # It would throw packages out first: they come after it.
for d in /opt/fm/deps/*/pkgs; do [ ! -d "$d" ] || rsync -a "$d/" "$BLOOD_CACHE_DIR/v1/pkgs/"; done
blood pkg fetch   # Checks them all, and gets those that the image does not have because package.lock is newer.
"""
# The same tree with the changed files as they were before the change.
BASE = r"""set -e
mkdir -p "/root/ws/$S/base/blood"; rsync -a --delete --checksum "/root/ws/$S/blood/" "/root/ws/$S/base/blood/"
cd "/root/ws/$S/base"; while IFS= read -r f; do rm -f "$f"; done </run-dir/base.files; tar xzf /run-dir/base.tgz --no-same-owner
"""
LATE = 120   # Seconds for a test that ran out of time at first.
SUMMARY = re.compile(r"listed=(\d+) picked=(\d+) executed=(\d+) passed=(\d+) failed=(\d+) skipped=(\d+) refused=(\d+)(?: cached=(\d+))?")
NATURE = re.compile(r" \(depth \d+, [A-Za-z]+\) (?:vm|native)$")


def findings(text):
    """What the quality gate calls new, without line numbers, which move with any edit."""
    after = text.partition("\nNEW findings:\n")[2]
    return {re.sub(r":\d+", "", l.strip()) for l in after.splitlines() if l.startswith("  ")}


def stolen():
    with open("/proc/stat") as file:
        ticks = [int(x) for x in file.readline().split()[1:9]]
    return ticks[7], sum(ticks)


def memory_file(box):
    """Where the kernel counts the container's memory."""
    said = subprocess.run(["docker", "inspect", "-f", "{{.Id}}", box], capture_output=True, text=True).stdout.strip()
    path = "/sys/fs/cgroup/system.slice/docker-%s.scope/memory.stat" % said
    return path if said and os.path.exists(path) else None


def anonymous(path):
    """MiB of the container's own memory, without files that the kernel merely keeps cached."""
    try:
        with open(path) as file:
            return int(file.readline().split()[1]) // 2**20
    except (OSError, TypeError, ValueError, IndexError):
        return 0


def failed_tests(text):
    """The tests that failed, and those of them that only ran out of time: the line before one that starts with "  fail" or "  timeout"."""
    lines, names, late = text.splitlines(), [], []
    for before, line in zip(lines, lines[1:]):
        if line.startswith(("  fail", "  timeout")) and NATURE.search(before):
            names.append(NATURE.sub("", before))
            if line.startswith("  timeout"):
                late.append(names[-1])
    return names, late


def reason(text):
    lines = [l.strip() for l in text.splitlines() if l.strip()]
    for pattern in (r"^FAIL", r"\bFAIL\b", r"^error|: error", r"^fail |AssertionError|Error:", r"rror"):
        for line in lines:
            if re.search(pattern, line):
                return line[:300]
    return lines[-1][:300] if lines else "no output"


def judged(step, number, state, code, seconds, raw, **more):
    """The result line of an attempt, from its exit code and everything it printed."""
    text = raw.decode("utf-8", "replace")
    needs = re.findall(r"^NEEDS (.+)$", text, re.M)
    result = dict(event="result", step=step["name"], kind=step["kind"], attempt=number, state=state, code=code, seconds=seconds, log_sha256=hashlib.sha256(raw).hexdigest(), **more)
    if code == 125:   # Docker itself: the container never began.
        result.update(state="infra", reason=reason(text))
    elif code == 75 and re.search(r"^NO VERDICT", text, re.M):   # The script says that the machine, not the change, was short of something.
        result.update(state="infra", reason=re.search(r"^NO VERDICT.*", text, re.M).group(0)[:300])
    elif code or state != "done":
        result["reason"] = reason(text)
    if needs:
        result["needs"] = needs[-1][:200]
    counts = SUMMARY.findall(text)
    if step["kind"] == "test":
        if counts:
            result["tests"] = dict(zip(("listed", "picked", "executed", "passed", "failed", "skipped", "refused", "cached"), (int(n or 0) for n in counts[-1])))
        elif code == 0:
            result.update(code=1, reason="no summary line: nothing shows that tests ran")
        result["failed"], result["late"] = failed_tests(text)
    return result


class Run:
    room = None   # MiB for the running steps together; None: what this machine has.

    def __init__(self, folder):
        self.dir = folder
        with open(os.path.join(folder, "run.json"), encoding="utf-8") as file:
            self.job = json.load(file)
        self.count, self.lock = 0, threading.Lock()
        os.makedirs(os.path.join(folder, "logs"), exist_ok=True)

    def note(self, **line):
        with self.lock, open(os.path.join(self.dir, "results.jsonl"), "a", encoding="utf-8") as file:
            file.write(json.dumps(line) + "\n")

    def attempt(self, step, number, argv, limit, where=""):
        """One command in a new container. The container is privileged (kernel modules, devices), so the machine is the boundary."""
        with self.lock:
            self.count += 1
            count = self.count
        log = "logs/%02d-%s-%d.log" % (count, re.sub(r"[^A-Za-z0-9_.-]+", "-", step["name"])[:60], number)
        box = "fm-step-%d" % count
        subprocess.run(["docker", "rm", "-f", box], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        base = "/root/ws/" + self.job["slot"]
        start = "" if step["kind"] == "setup" else 'mkdir -p "$FM_BIN"; rm -rf "$FM_WORK"; mkdir -p "$FM_WORK"; cd %s%s/blood; ' % (base, where)
        command = ["docker", "run", "--rm", "--init", "--name", box, "--network", "fm", "--privileged", "--shm-size", "2g", "-v", "fm-ws:/root/ws",
                   "-v", "/dev:/dev", "-v", "/lib/modules:/lib/modules:ro", "-v", self.dir + ":/run-dir:ro", "-e", "S=" + self.job["slot"],
                   "-e", "TREE=" + self.job["tree"], "-e", "FM_IMAGE_STRICT=1", "-e", "BLOOD_JOBS=%d" % min(8, os.cpu_count() or 8), "-e", "FM_BIN=%s/bin" % base, "-e", "FM_WORK=%s/scratch-%d" % (base, count),
                   "-e", "QUALITY_DB=%s%s/%s" % (base, where, step.get("db", "db")), "-e", "BLOOD_CACHE_DIR=%s/cache" % base, "-e", "BLOOD_CACHE_MAX_GB=off", "-e", "PATH=/root/.blood/bin:/root/fm/bin:/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                   self.job["image"], "sh", "-c", start + 'exec "$@"', "step"] + argv
        self.note(event="start", step=step["name"], attempt=number, at=time.time())
        before, begin, state, peak = stolen(), time.time(), "done", 0
        with open(os.path.join(self.dir, log), "wb") as file:
            child = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=file, stderr=subprocess.STDOUT)
            memory = None
            while True:
                try:
                    code = child.wait(timeout=1)
                    break
                except subprocess.TimeoutExpired:
                    memory = memory or memory_file(box)
                    peak = max(peak, anonymous(memory))
                if time.time() - begin > limit:
                    subprocess.run(["docker", "stop", "-t", "15", box], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                    child.wait()
                    code, state = -1, "timeout"
                    break
        after, ended = stolen(), time.time()
        subprocess.run(["docker", "run", "--rm", "-v", "fm-ws:/root/ws", self.job["image"], "rm", "-rf", "%s/scratch-%d" % (base, count)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        with open(os.path.join(self.dir, log), "rb") as file:
            raw = file.read()
        return judged(step, number, state, code, round(ended - begin, 1), raw, log=log, peak_mib=peak,
                      steal=round(100 * (after[0] - before[0]) / max(1, after[1] - before[1]), 1))

    def step(self, step):
        db = ["--db", "/root/ws/%s/%s" % (self.job["slot"], step.get("db", "db"))]
        argv = list(step["argv"])
        if step["kind"] in ("check", "build", "test"):
            argv = argv[:2] + db + argv[2:]
        members = step.get("members", [])
        if step["kind"] in ("check", "test") and not members and not step.get("filters"):
            members = self.job["members"]
        argv = [a.replace("$FM_BIN", "/root/ws/%s/bin" % self.job["slot"]) for a in argv] + members
        for name in step.get("filters", []):
            argv += ["-k", name]
        argv += step.get("extra", [])
        first = self.attempt(step, 1, argv, step["limit"])
        if step.get("compare") and first["state"] == "done" and first["code"] and os.path.exists(os.path.join(self.dir, "base.tgz")):
            self.compare(step, argv, first)
        self.note(**first)
        if first["state"] != "done" or first["code"] in (0, 77) or not step.get("again", step["kind"] == "test") or self.job["once"]:
            return first
        if step["kind"] == "test":
            names = first["failed"]
            # One failure of a hostile test is a finding; running out of Blood's 30 s beside seven others is none. A run that failed without naming tests is not a matter of luck either.
            if not names or len(names) != first.get("tests", {}).get("failed") or len(names) > 20 or any(("hostile:" in n or n.startswith("freemix.persistence.")) and n not in first["late"] for n in names):
                return first
            for name in names:
                argv += ["-k", name] + ["--timeout=%s=%d" % (name, LATE)] * (name in first["late"])
        second = self.attempt(step, 2, argv, step["limit"])
        self.note(**second)
        return second

    def compare(self, step, argv, first):
        """Judges the tree without the change, too. Findings that are there as well are not the change's."""
        read = lambda result: open(os.path.join(self.dir, result["log"]), encoding="utf-8", errors="replace").read()
        made = self.attempt(dict(name="base tree", kind="setup"), 1, ["sh", "-c", BASE], 600)
        if made["code"] == 0:
            before = self.attempt(dict(step, name=step["name"] + " of the base"), 1, argv, step["limit"], "/base")
            mine, theirs = findings(read(first)), findings(read(before))
            # Without a finding on either side something else went wrong, and nothing is excused.
            if mine and theirs and before["state"] == "done":
                first.update(base_log=before["log"], base_log_sha256=before["log_sha256"], new=sorted(mine - theirs), inherited=len(mine & theirs))
                if mine - theirs:
                    first["reason"] = "%d findings of this change (and %d that the base has too)" % (len(mine - theirs), len(mine & theirs))

    def all(self):
        setup = dict(name="unpack", kind="setup")
        got = self.attempt(setup, 1, ["sh", "-c", SETUP], 600)
        if got["code"] or got["state"] != "done":
            got["state"] = "infra"
        self.note(**got)
        if got["state"] == "infra":
            return
        self.schedule(self.job["steps"])

    def cancel(self, workers):
        """Pool runs can stop remote jobs before the scheduler exits."""

    def schedule(self, steps):
        workers = []
        try:
            self._schedule(steps, workers)
        except KeyboardInterrupt:
            # Outside the scheduler condition: workers must be able to finish.
            self.cancel(workers)
            raise

    def _schedule(self, steps, workers):
        """Starts, in the order of the list, every step whose turn has come: what it waits for has ended, nobody uses its database, and its memory
        fits beside the running ones. A step too big for the machine runs alone."""
        room = self.room if self.room is not None else os.sysconf("SC_PHYS_PAGES") * os.sysconf("SC_PAGE_SIZE") // 2**20 - 1280
        waiting, running, ended, lost, stopped = list(steps), {}, set(), set(), ""
        names, turn = {s["name"] for s in steps}, threading.Condition()

        def work(step):
            nonlocal stopped
            try:
                last = self.step(step)
            except Exception as error:
                last = dict(event="result", step=step["name"], kind=step["kind"], attempt=1, state="infra", code=-1, seconds=0, reason="runner: %s" % error)
                self.note(**last)
            with turn:
                if last["state"] != "done" or last["code"]:
                    if step.get("program"):
                        lost.add(step["program"])
                    if step.get("stop"):
                        stopped = step["name"] + " failed"
                del running[step["name"]]
                ended.add(step["name"])
                turn.notify()

        with turn:
            while waiting or running:
                for step in list(waiting):
                    if any(n in names and n not in ended for n in step.get("after", [])):
                        continue
                    missing = [p for p in step.get("needs_programs", []) if p in lost]
                    if stopped or missing:
                        self.note(event="result", step=step["name"], kind=step["kind"], attempt=1, state="blocked", code=-1, seconds=0,
                                  reason=stopped or "not built: " + " ".join(missing))
                        waiting.remove(step)
                        ended.add(step["name"])
                        continue
                    if running and (sum(s.get("weight", room) for s in running.values()) + step.get("weight", room) > room
                                    or any(s.get("db", "db") == step.get("db", "db") for s in running.values())):
                        continue
                    waiting.remove(step)
                    running[step["name"]] = step
                    worker = threading.Thread(target=work, args=(step,), daemon=True)
                    workers.append(worker)
                    worker.start()
                if running:
                    turn.wait()
                elif waiting and all(any(n in names and n not in ended for n in s.get("after", [])) for s in waiting):
                    for step in waiting:   # They wait for each other.
                        self.note(event="result", step=step["name"], kind=step["kind"], attempt=1, state="infra", code=-1, seconds=0, reason="the plan is circular")
                    return


def main():
    folder = os.path.abspath(sys.argv[1])
    run = Run(folder)
    with open(os.path.expanduser("~/fm/busy"), "w") as lock:
        fcntl.flock(lock, fcntl.LOCK_EX)   # One run at a time on a machine; a second one waits its turn.
        try:
            run.all()
            run.note(event="end")
        except Exception as error:
            run.note(event="end", error="%s: %s" % (type(error).__name__, error))


if __name__ == "__main__":
    main()
