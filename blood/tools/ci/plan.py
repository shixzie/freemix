"""What a pipeline runs for a set of changed files, and what its results mean. No machine and no network is used here."""
import datetime
import glob
import os
import re
import tomllib

HERE = os.path.dirname(os.path.abspath(__file__))
GREEN = ("pass", "flaky", "quarantined", "skipped", "inherited")   # inherited: red before the change, and no worse with it
NAME, DEP = re.compile(r'\bname:\s*"([^"]+)"'), re.compile(r'Dep\s*\{\s*name:\s*"([^"]+)"')

# MiB at the peak, for steps that run side by side. The guard also wants 1,000 MiB to stay free, or it stops its own build.
WEIGHT = dict(daemon=12800, check=6656, build=5120, whole=14600, suites=13600, test=5120, quality=7680, script=1024)
SUITES = {"apps/freemixd", "apps/freemix-cli", "apps/freemix-studio"}   # Their tests together took 13,470 MiB on 24 Dec 2026.
GUARD = 'rm -f "$FM_BIN/freemixd"; code=0; sh tools/e2e/%s || code=$?; [ ! -x "$FM_WORK/freemixd" ] || cp "$FM_WORK/freemixd" "$FM_BIN/freemixd"; exit $code'


class Wrong(Exception):
    pass


def inside(tree, path):
    """The path, if it leads to a file of this tree. A change can hold links; none may lead the dispatcher to a file of its own machine."""
    if not os.path.realpath(path).startswith(os.path.realpath(tree) + os.sep):
        raise Wrong("%s leads out of the tree" % os.path.relpath(path, tree))
    return path


def packages(tree):
    """name -> (folder, names it depends on, for tests too), for every package and program of the workspace."""
    found = {}
    with open(inside(tree, os.path.join(tree, "workspace.blood")), encoding="utf-8") as file:
        members = re.search(r"members:\s*\[(.*?)\]", re.sub(r"//[^\n]*", "", file.read()), re.S)
    named = re.findall(r'"([^"]+)"', members.group(1)) if members else []
    if not all(re.fullmatch(r"[a-z0-9_-]+/(\*|[a-z0-9_-]+)", m) for m in named):
        raise Wrong("workspace.blood: members are FOLDER/* or FOLDER/NAME")
    for path in sorted(p for m in named for p in glob.glob(os.path.join(tree, m, "package.blood"))):
        with open(inside(tree, path), encoding="utf-8") as file:
            text = re.sub(r"//[^\n]*", "", file.read())
        name = NAME.search(text)
        if not name:
            raise Wrong("no name in " + path)
        found[name.group(1)] = (os.path.relpath(os.path.dirname(path), tree), set(DEP.findall(text)))
    if not found:
        raise Wrong("no packages below " + tree)
    return found


def dependents(found, start):
    """The packages in `start` and everything that depends on them, directly or not."""
    reached, grew = set(start), True
    while grew:
        more = {n for n, (_, deps) in found.items() if n not in reached and deps & reached}
        reached |= more
        grew = bool(more)
    return reached


def links(found, start):
    """Everything that `start` depends on, with itself."""
    reached, todo = set(), [start]
    while todo:
        name = todo.pop()
        if name in found and name not in reached:
            reached.add(name)
            todo.extend(found[name][1])
    return reached


def table(path, columns):
    with open(path, encoding="utf-8") as file:
        rows = [l.rstrip("\n").split("\t") for l in file if l.strip() and not l.startswith("#")]
    for row in rows:
        if len(row) < columns:
            raise Wrong("%s: a line with %d cells, %d wanted" % (path, len(row), columns))
    return rows


def pipeline(name):
    path = os.path.join(HERE, "pipelines", name + ".toml")
    if not os.path.isfile(path):
        raise Wrong("no pipeline " + name)
    with open(path, "rb") as file:
        return tomllib.load(file)


def quarantine(today, path=None):
    held = {}
    for item, owner, since, until, reason in (r[:5] for r in table(path or os.path.join(HERE, "quarantine.tsv"), 5)):
        begin, end = datetime.date.fromisoformat(since), datetime.date.fromisoformat(until)
        if not owner or not reason or (end - begin).days > 14:
            raise Wrong("quarantine of %s: owner, reason and at most 14 days are needed" % item)
        if end < today:
            raise Wrong("quarantine of %s ended on %s: repair it, or the coordinator renews it" % (item, until))
        held[item] = dict(owner=owner, until=until, reason=reason)
    return held


def change(tree, files, conf):
    """The steps for these changed files (paths below blood/), and why."""
    found = packages(tree)
    folders = {folder: name for name, (folder, _) in found.items()}
    everything = [f for f in files if not f.endswith(".md") and any(f == e or (e.endswith("/") and f.startswith(e)) for e in conf["everything"])]
    changed = {folders["/".join(f.split("/")[:2])] for f in files if "/".join(f.split("/")[:2]) in folders}
    for start, programs in conf.get("read_by", {}).items():
        if any(f.startswith(start) for f in files):
            changed |= {program_of(found, p) for p in programs} - {None}
    changed = set(found) if everything else changed
    reached = dependents(found, changed)
    members = sorted(found[n][0] for n in reached)
    steps = [dict(name="check", kind="check", argv=["blood", "check"], limit=900, weight=WEIGHT["check"], stop=True)]
    listed = table(inside(tree, os.path.join(tree, "tools/package/programs.tsv")), 3)
    entries, released = {r[0]: r[1] for r in listed}, {r[0] for r in listed if r[2] == "yes"}
    rows = {r[0]: r for r in table(inside(tree, os.path.join(tree, "tools/e2e/MANIFEST.tsv")), 7)}
    scripts = [s for s in conf["smoke"]]
    edited = set()
    # A changed script runs too, if these programs are all it needs and it does not have to be alone on its machine.
    for f in files:
        name = re.sub(r"\.py$", ".sh", os.path.basename(f))   # A judge in Python belongs to the script of its name.
        row = rows.get(name)
        if f.startswith("tools/e2e/"):
            edited.add(name)
        if f.startswith("tools/e2e/") and row and name not in scripts and row[1] != "-" and "quiet" not in (row[7] if len(row) > 7 else "").split(",") \
                and set(row[1].split(",")) <= set(conf["programs"]):
            scripts.append(name)
    built, chosen = [], []
    for script in scripts:
        if script not in rows:
            raise Wrong("%s is not in MANIFEST.tsv" % script)
        needs = rows[script][1].split(",")
        touched = script not in conf["smoke"] or script in edited or any(links(found, entries[p].rsplit(".", 1)[0]) & changed or program_of(found, p) in reached for p in needs)
        if touched:
            chosen.append(script)
            built += [p for p in needs if p not in built]
    if "freemixd" in built:
        # The guard builds the daemon from nothing with the very command of a development build, so its result is the one that the scripts get.
        guard = script_step(rows[conf["guard"]])
        steps.insert(0, dict(guard, name="freemixd, " + conf["guard"], argv=["sh", "-c", GUARD % conf["guard"]], limit=1200, again=False, program="freemixd",
                             weight=WEIGHT["daemon"], db="none", after=[]))
    for program in built:
        if program == "freemixd":
            continue
        steps.append(dict(name="build " + program, kind="build", argv=["blood", "build", "--dev", entries[program], "-o", "$FM_BIN/" + program], limit=1500, program=program, weight=WEIGHT["build"], after=["check"]))
    judged = [p for p in built if p in released]
    if judged:
        if conf["promise"] not in rows:
            raise Wrong("%s is not in MANIFEST.tsv" % conf["promise"])
        steps.append(script_step(rows[conf["promise"]][:1] + [",".join(judged)] + rows[conf["promise"]][2:]))
    for script in chosen:
        if script != conf["promise"]:
            steps.append(script_step(rows[script]))
    if members:
        steps.append(dict(name="tests", kind="test", argv=["blood", "test"], members=members, limit=3600, weight=WEIGHT["whole" if len(members) > 60 else "suites" if SUITES & set(members) else "test"], after=["check"]))
    steps.append(dict(name="quality", kind="script", argv=["sh", "tools/e2e/quality.sh"], limit=2400, again=False, needs_programs=[], weight=WEIGHT["quality"], db="quality", compare=True))
    why = dict(files=len(files), changed=sorted(changed) if not everything else ["everything, because of " + everything[0]], members=len(members), of=len(found))
    return steps, why


def size(steps):
    """The machine these steps need. A `default` one has 8 GB; the quality gate alone takes 7.3 and would swap there."""
    heavy = lambda s: s.get("weight", 0) > 6144 or "freemixd" in " ".join(s["argv"]) or "quality.sh" in " ".join(s["argv"]) or SUITES & set(s.get("members", []))
    whole = lambda s: s["kind"] == "test" and not s.get("members")
    return "large" if any(heavy(s) or whole(s) for s in steps) else "default"


def program_of(found, program):
    """The package in apps/PROGRAM."""
    return next((n for n, (folder, _) in found.items() if folder == "apps/" + program), None)


def script_step(row):
    name = row[0].split()
    return dict(name=row[0], kind="script", argv=["sh", "tools/e2e/" + name[0]] + name[1:], limit=min(3600, max(300, 3 * int(row[3]))),
                weight=WEIGHT["script"], db="none " + row[0], after=["freemixd, mem_daemon.sh"] + ["build " + p for p in row[1].split(",")],
                again=row[5] != "persistence", needs_programs=[] if row[1] == "-" else row[1].split(","))


def judge(step, attempts, held, expected_skips):
    """One verdict for a step from its attempts; every attempt has state (done, timeout, infra, blocked), code and needs."""
    if not attempts:
        return "infra", "it never ran"
    last = attempts[-1]
    if last["state"] == "blocked":
        return "blocked", last.get("reason", "")
    if last["state"] == "infra":
        return "infra", last.get("reason", "")
    if last["state"] == "done" and last["code"] == 0:
        return ("pass", "") if len(attempts) == 1 else ("flaky", "failed, then passed: " + attempts[0].get("reason", ""))
    if last["state"] == "done" and last.get("new") == [] and last.get("inherited"):
        return "inherited", "NOT OF THIS CHANGE: the base has the same %d findings" % last["inherited"]
    if last["state"] == "done" and last["code"] == 77 and last.get("needs"):
        if step["name"] in expected_skips:
            return "skipped", "needs " + last["needs"]
        return "fail", "skipped here, which this pipeline does not expect: needs " + last["needs"]
    names = last.get("failed") or []
    if names and len(names) == last.get("tests", {}).get("failed") and all(n in held for n in names):
        return "quarantined", ", ".join("%s (%s, until %s)" % (n, held[n]["owner"], held[n]["until"]) for n in names)
    if step["name"] in held:
        return "quarantined", "%s, until %s: %s" % (held[step["name"]]["owner"], held[step["name"]]["until"], last.get("reason", ""))
    if last["state"] == "timeout":
        return "timeout", "longer than %d s" % step["limit"]
    return "fail", last.get("reason", "")


def overall(verdicts):
    """The run's exit code: 0 green, 1 the change is at fault, 4 the machine or the provider is."""
    if any(v in ("fail", "timeout") for v in verdicts):
        return 1
    if not verdicts or any(v not in GREEN for v in verdicts):
        return 4
    return 0
