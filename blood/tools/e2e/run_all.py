"""The release train: every end-to-end script against one set of executables.

Exit status: 0 all passed, 1 something failed, 2 the manifest or the call is wrong,
3 nothing failed but something was skipped (an executable is missing, or nobody listed the script) or gave no verdict."""
import argparse
import glob
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import time

HERE = os.path.dirname(os.path.abspath(__file__))
ROOT = os.path.dirname(os.path.dirname(HERE))
COLUMNS = ["script", "executables", "packages", "seconds", "features", "area", "kind", "needs"]
KINDS = ("check", "bench", "survey")
NEEDS = 77
NO_VERDICT = 75


def die(text):
    print("run_all: " + text, file=sys.stderr)
    sys.exit(2)


def file_of(script):
    """A row may give arguments after the name of its script: `grade_daemon.sh --linear`."""
    return script.split()[0]


def words(cell):
    return [] if cell == "-" else cell.split(",")


def manifest():
    """The rows in order, then one for each script that nobody has listed yet: it is skipped, but seen."""
    rows, libraries, mac = [], set(), set()
    with open(os.path.join(HERE, "MANIFEST.tsv"), encoding="utf-8") as file:
        for number, line in enumerate(file, 1):
            line = line.rstrip("\n")
            if line.startswith("#library "):
                libraries.update(line.split()[1:])
            if line.startswith("#mac "):
                mac.update(line.split()[1:])
            if not line or line.startswith("#"):
                continue
            cells = line.split("\t")
            if len(cells) == len(COLUMNS) - 1:
                cells.append("-")
            if len(cells) != len(COLUMNS) or cells[6] not in KINDS or not cells[3].isdigit():
                die("MANIFEST.tsv:%d is not a row of %s" % (number, ", ".join(COLUMNS)))
            rows.append(dict(zip(COLUMNS, cells)))
    listed = [r["script"] for r in rows]
    here = {os.path.basename(p) for p in glob.glob(os.path.join(HERE, "*.sh"))} - {"run_all.sh"}
    wrong = ["%s is listed twice" % s for s in sorted(set(listed)) if listed.count(s) > 1]
    if wrong:
        die("; ".join(wrong))
    for r in rows:
        r["why"] = "" if file_of(r["script"]) in here else "no such script"
    blank = dict(executables="-", packages="-", seconds="0", features="-", area="-", kind="check", needs="-", why="not in MANIFEST.tsv")
    return rows + [dict(blank, script=s, why="run by hand on a Mac" if s in mac else blank["why"]) for s in sorted(here - {file_of(l) for l in listed} - libraries)]


def owned(work):
    """Processes whose environment or command line names this script's scratch directory."""
    needle, found = os.fsencode(work), []
    for name in os.listdir("/proc") if os.path.isdir("/proc") else []:
        if not name.isdigit() or int(name) == os.getpid():
            continue
        try:
            args = open("/proc/%s/cmdline" % name, "rb").read()
            if needle in args or needle in open("/proc/%s/environ" % name, "rb").read():
                found.append((int(name), args.replace(b"\0", b" ").decode("utf-8", "replace")[:90]))
        except OSError:
            pass
    return found


def sweep(work):
    """Ends what a script left running and says what that was."""
    left = owned(work)
    for _ in range(20):  # What the script has just ended needs a moment to go.
        if not left:
            break
        time.sleep(0.1)
        left = owned(work)
    for _ in range(20):
        rest = owned(work)
        if not rest:
            break
        for pid, _ in rest:
            try:
                os.kill(pid, signal.SIGKILL)
            except OSError:
                pass
        time.sleep(0.1)
    return left


def cpu():
    """Busy and total ticks of all CPUs; the first is used to say how busy the machine was before."""
    try:
        t = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    except (OSError, ValueError):
        return 0, 1
    return sum(t) - t[3] - t[4], sum(t)


def busy(seconds=1.0):
    a = cpu()
    time.sleep(seconds)
    b = cpu()
    return round(100 * (b[0] - a[0]) / max(1, b[1] - a[1]))


def reason_of(text):
    """The line that tells most about a failure."""
    lines = [l.strip() for l in text.splitlines() if l.strip()]
    for pattern in (r"^FAIL", r"\bFAIL\b", r"AssertionError|Error:", r"rror"):
        for line in lines:
            if re.search(pattern, line):
                return line[:220]
    return lines[-1][:220] if lines else "no output"


# These only fetch and install: tools/e2e/present.sh. The other three are refused such a call and do the rest of their work.
REFUSED = ("apt apt-get apt-cache aptitude dnf yum microdnf zypper pacman apk brew snap flatpak npm npx pnpm yarn bunx uv uvx pip pip3 pipx gem cargo rustup go conda "
           "docker podman debootstrap").split()
PARTLY = {"git": "clone | fetch | pull | submodule", "dpkg": "-i | --install", "rpm": "-i* | -U* | -F* | --install | --upgrade"}


def traps(folder):
    """A folder that goes first in PATH. Every installer in it writes down its call and fails."""
    shutil.rmtree(folder, ignore_errors=True)
    os.makedirs(folder)
    called = os.path.join(folder, "called")
    open(called, "w").close()
    os.chmod(called, 0o666)
    for name in REFUSED + sorted(PARTLY):
        refuse = "{ echo \"%s $*\" >>'%s'; echo \"INSTALLER REFUSED: %s $*\" >&2; exit 99; }" % (name, called, name)
        if name in PARTLY:
            real = shutil.which(name)
            if not real:
                continue
            body = "for word in \"$@\"; do case \"$word\" in %s) %s ;; esac; done\nexec '%s' \"$@\"\n" % (PARTLY[name], refuse, real)
        else:
            body = refuse + "\n"
        path = os.path.join(folder, name)
        with open(path, "w", encoding="utf-8") as file:
            file.write("#!/bin/sh\n" + body)
        os.chmod(path, 0o755)
    return called


def may_install(script):
    """The few that say so in their text, and only when a person has allowed it."""
    with open(os.path.join(ROOT, "tools/e2e", file_of(script)), encoding="utf-8") as file:
        return os.environ.get("FM_NETWORK") == "1" and bool(re.search(r"^[^#\n]*\basks_network ", file.read(), re.M))


def run(row, out, bin_dir, limit, keep):
    name = row["script"]
    short = re.sub(r"[^A-Za-z0-9_]+", "-", name.replace(".sh", "", 1))
    log = os.path.join(out, "logs", short + ".log")
    result = dict(script=name, result="SKIP", reason="", seconds=0, passes=0, before=busy())
    if row["why"]:
        result["reason"] = row["why"]
        return result
    missing = [e for e in words(row["executables"]) if not os.access(os.path.join(bin_dir, e), os.X_OK)]
    if missing:
        result["reason"] = "not built: " + " ".join(missing)
        return result
    if os.path.exists(log):
        n = 1
        while os.path.exists("%s.%d" % (log, n)):
            n += 1
        os.rename(log, "%s.%d" % (log, n))
    work = os.path.join(out, "work", short)
    shutil.rmtree(work, ignore_errors=True)
    os.makedirs(work, mode=0o755)          # not for others to change, also with umask 0002: freemixd refuses files in such a folder
    env, called = dict(os.environ, FM_BIN=bin_dir, FM_WORK=work), ""
    if not may_install(name):
        called = traps(os.path.join(out, "traps"))
        # pip is also reached as a module of Python: then it finds no index.
        env.update(PATH=os.path.dirname(called) + os.pathsep + env.get("PATH", os.defpath), PIP_NO_INDEX="1", PIP_REQUIRE_VIRTUALENV="1")
    begin, why = time.time(), ""
    with open(log, "wb") as file:
        child = subprocess.Popen(["sh", "tools/e2e/" + file_of(name)] + name.split()[1:], cwd=ROOT, env=env, stdin=subprocess.DEVNULL,
                                 stdout=file, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            code = child.wait(timeout=limit)
        except subprocess.TimeoutExpired:
            why = "ran longer than %d s" % limit
            # Its own clean-up first.
            os.killpg(child.pid, signal.SIGTERM)
            try:
                child.wait(timeout=15)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid, signal.SIGKILL)
                child.wait()
            code = -1
    result["seconds"] = round(time.time() - begin, 1)
    left = sweep(work)
    with open(log, encoding="utf-8", errors="replace") as file:
        text = file.read()
    result["passes"] = len(re.findall(r"^PASS\b", text, re.M))
    notes = []
    if code == 0 and row["kind"] == "check" and result["passes"] == 0 and not re.search(r"\bok\b|^PASS|same ", text, re.M | re.I):
        notes.append("it reports no check")
    if left:
        notes.append("left running: " + "; ".join(sorted({c for _, c in left}))[:160])
    result["result"] = "PASS" if code == 0 else "FAIL"
    calls = []
    if called:
        with open(called, encoding="utf-8", errors="replace") as file:
            calls = file.read().splitlines()
    if calls:
        result["result"], result["reason"] = "FAIL", "; ".join(["it called an installer: " + calls[0][:200]] + notes)
        return result
    # A script that finds this machine lacks something says "NEEDS what" and ends with 77. Neither alone is enough.
    lacks = re.findall(r"^NEEDS (.+)$", text, re.M)
    if code == NEEDS and lacks:
        result["result"], result["reason"] = "SKIP", "; ".join(["needs " + lacks[-1][:200]] + notes)
        return result
    # A script that finds this machine too small or too busy to judge by says "NO VERDICT: why" and ends with 75.
    none = re.findall(r"^NO VERDICT:? *(.*)$", text, re.M)
    if code == NO_VERDICT and none:
        result["result"], result["reason"] = "NONE", "; ".join(["no verdict: " + none[-1][:300]] + notes)
        return result
    result["reason"] = "; ".join(([why or "exit %d: %s" % (code, reason_of(text))] if code else []) + notes)
    if not keep or code == 0:
        shutil.rmtree(work, ignore_errors=True)
    return result


def table(results):
    width = max([len(r["script"]) for r in results] + [6])
    print("%-*s  %-6s %8s %6s %5s  %s" % (width, "script", "result", "seconds", "passes", "busy%", "reason"))
    for r in results:
        print("%-*s  %-6s %8.1f %6d %5d  %s" % (width, r["script"], r["result"], r["seconds"], r["passes"], r["before"], r["reason"]))
    count = lambda k: sum(r["result"] == k for r in results)
    print("total %d: %d passed, %d failed, %d skipped, %d without a verdict, %.0f s, %d PASS lines" % (
        len(results), count("PASS"), count("FAIL"), count("SKIP"), count("NONE"), sum(r["seconds"] for r in results), sum(r["passes"] for r in results)))


def verdict(results):
    kinds = {r["result"] for r in results}
    return 1 if "FAIL" in kinds else 3 if kinds & {"SKIP", "NONE"} else 0


def load(out):
    path = os.path.join(out, "results.jsonl")
    return [json.loads(l) for l in open(path, encoding="utf-8")] if os.path.exists(path) else []


def alive(pid):
    try:
        return b"run_all.py" in open("/proc/%d/cmdline" % pid, "rb").read()
    except OSError:
        return False


def status(out):
    try:
        state = json.load(open(os.path.join(out, "state.json"), encoding="utf-8"))
    except (OSError, ValueError):
        die("no run in " + out)
    results = load(out)
    if results:
        table(results)
    if state["now"] == "done":
        print("DONE")
        return verdict(results)
    if not alive(state["pid"]):
        print("DEAD in " + state["now"])
        return 1
    print("RUNNING %s for %d s, %d of %d done" % (state["now"], time.time() - state["since"], len(results), state["all"]))
    return 0


def main():
    parser = argparse.ArgumentParser(prog="run_all.sh", description="Runs the scripts of MANIFEST.tsv one after another.")
    parser.add_argument("--only", help="script names, with or without .sh, separated by commas")
    parser.add_argument("--skip", default="", help="script names to leave out")
    parser.add_argument("--area", help="owner areas")
    parser.add_argument("--feature", help="roadmap feature ids")
    parser.add_argument("--kind", help="check, bench or survey")
    parser.add_argument("--timeout", type=int, help="seconds for each script; three times its expected time, at least 300, if absent")
    parser.add_argument("--out", help="directory for logs, results and scratch; $FM_WORK/train if absent")
    parser.add_argument("--keep", action="store_true", help="keep the scratch directory of a failed script (it may hold test secrets)")
    parser.add_argument("--list", action="store_true", help="print what would run")
    parser.add_argument("--background", action="store_true", help="go on in the background")
    parser.add_argument("--status", metavar="DIR", help="how far the run in DIR is, and its table")
    a = parser.parse_args()
    if a.status:
        return status(os.path.abspath(a.status))
    rows = manifest()
    name = lambda s: s if s.endswith(".sh") else s + ".sh"
    if a.only:
        wanted = [name(s) for s in a.only.split(",")]
        unknown = set(wanted) - {file_of(r["script"]) for r in rows}
        if unknown:
            die("not in the manifest: " + " ".join(sorted(unknown)))
        rows = [r for r in rows if file_of(r["script"]) in wanted]
    left_out = {name(s) for s in a.skip.split(",") if s}
    rows = [r for r in rows if file_of(r["script"]) not in left_out]
    for key, chosen in (("area", a.area), ("features", a.feature), ("kind", a.kind)):
        if chosen:
            rows = [r for r in rows if set(words(r[key])) & set(chosen.split(","))]
    if not rows:
        die("nothing to run")
    if a.list:
        for r in rows:
            print("\t".join(r[c] for c in COLUMNS))
        return 0
    if not os.environ.get("FM_BIN") or not (a.out or os.environ.get("FM_WORK")):
        die("set FM_BIN to the built executables, and --out or FM_WORK")
    bin_dir = os.path.abspath(os.environ["FM_BIN"])
    out = os.path.abspath(a.out or os.path.join(os.environ["FM_WORK"], "train"))
    os.makedirs(os.path.join(out, "logs"), exist_ok=True)
    if a.background and os.fork():
        print("started; --status " + out)
        sys.stdout.flush()
        os._exit(0)
    if a.background:
        os.setsid()
        quiet = os.open(os.path.join(out, "train.log"), os.O_WRONLY | os.O_CREAT | os.O_APPEND, 0o600)
        for fd in (1, 2):
            os.dup2(quiet, fd)
        os.dup2(os.open(os.devnull, os.O_RDONLY), 0)
    results = []
    open(os.path.join(out, "results.jsonl"), "w").close()

    def note(now):
        with open(os.path.join(out, "state.new"), "w", encoding="utf-8") as file:
            json.dump(dict(pid=os.getpid(), now=now, since=time.time(), all=len(rows)), file)
        os.replace(os.path.join(out, "state.new"), os.path.join(out, "state.json"))

    for row in rows:
        note(row["script"])
        result = run(row, out, bin_dir, a.timeout or max(300, 3 * int(row["seconds"])), a.keep)
        results.append(result)
        with open(os.path.join(out, "results.jsonl"), "a", encoding="utf-8") as file:
            file.write(json.dumps(result) + "\n")
        print("%-5s %s %.1f s %s" % (result["result"], result["script"], result["seconds"], result["reason"]), flush=True)
    note("done")
    print()
    table(results)
    return verdict(results)


if __name__ == "__main__":
    sys.exit(main())
