"""The quality gate behind quality.sh: bandage and `blood lint` against their baselines."""
import collections, json, os, re, subprocess, sys, time

MODE, OUT, DB = sys.argv[1:4]
BANDAGE = "bandage-baseline.json"
LINT = "lint-baseline.tsv"
STRICT = {"allow": [], "affine": [], "lexicon": True}
TEST = re.compile(r"(_tests?|_spec)\.blood$")
HEAD = re.compile(r"^(?:@.*\)\s*|@\w+\s*)*(?:pub |priv )?(?:fn|struct|enum|const|type|service|layer|trait|bundle|refined)\s+([\w.]+)")
IGNORE = re.compile(r"//\s*lint-ignore\s+(\w+)(?:\s+--\s+(\S.*))?")
BANDAGE_IGNORE = re.compile(r"//\s*bandage-ignore-next-line\s+[\w-]+(?:\s+--\s+(\S.*))?")


def stop(text):
    print("FAIL: " + text)
    sys.exit(1)


def sources():
    """Every source file by path, and the file and line of each definition and test by its full name."""
    files, where = {}, {}
    for top in ("pkgs", "apps"):
        for base, dirs, names in os.walk(top):
            dirs[:] = sorted(d for d in dirs if not d.startswith("."))
            for name in sorted(names):
                path = os.path.join(base, name)
                if not name.endswith(".blood") or not os.path.isfile(path):
                    continue
                with open(path, encoding="utf-8") as f:
                    lines = f.read().split("\n")
                files[path] = lines
                space = ""
                for number, line in enumerate(lines, 1):
                    if line.startswith("namespace "):
                        space = line[10:].split("//")[0].strip(" ;\r")
                    test = re.match(r'test "((?:[^"\\]|\\.)*)"', line)
                    head = test or HEAD.match(line)
                    if head:
                        where.setdefault(space + "." + head[1].replace('\\"', '"'), (path, number))
    return files, where


def run_bandage():
    report = os.path.join(OUT, "bandage.json")
    done = subprocess.run(["bandage", "--format", "json", "--top", "0", "--fail-on", "never"], capture_output=True, text=True)
    if done.returncode != 0:
        stop("bandage could not run: " + (done.stderr.strip() or "exit %d" % done.returncode)[:600])
    with open(report, "w") as f:
        f.write(done.stdout)
    data = json.loads(done.stdout)
    found = data["findings"]
    unread = [f for f in found if f["rule"] == "parse-error"]
    if unread:
        stop("bandage could not read %d files, the first is %s:%d (%s)" % (len(unread), unread[0]["path"], unread[0]["line"], unread[0]["message"]))
    return data["summary"], found


def run_lint(files, where):
    """`blood lint` with every rule on, as rows of (rule, file, line, definition, message)."""
    with open("blood-lint.json") as f:
        if json.load(f) != STRICT:
            stop("blood-lint.json must stay %s: every rule on, nothing allowed" % json.dumps(STRICT))
    done = subprocess.run(["blood", "lint", "--db", DB, "--json", "--dead", "--all-errors"], capture_output=True, text=True)
    with open(os.path.join(OUT, "lint.json"), "w") as f:
        f.write(done.stdout)
    try:
        data = json.loads(done.stdout)
        found, dead = data["findings"], data["dead"]
    except (ValueError, KeyError, TypeError):
        stop("blood lint judged nothing (exit %d); the tree must pass `blood check` first: %s" % (done.returncode, (done.stdout + done.stderr).strip()[:800]))
    rows, hidden, vendored = [], 0, 0
    for f in found:
        span = f.get("span") or {}
        path, line = span.get("file"), span.get("line")
        if not path:
            path, line = where.get(f["def_name"], ("", 0))
        vendored += path.startswith("vendor/")
        if path not in files:
            continue  # a definition of a dependency under .blood/pkgs
        above = IGNORE.search(files[path][line - 2]) if line > 1 else None
        if above and above[1] == f["rule"] and above[2]:
            hidden += 1
            continue
        rows.append((f["rule"], path, line, f["def_name"], f["message"]))
    for rule, key in (("dead", "dead"), ("test_only", "test_only")):
        for d in dead[key]:
            if d["file"] in files:
                rows.append((rule, d["file"], d["line"], d["name"], "no program reaches it" if rule == "dead" else "only tests reach it"))
    if vendored:
        print("third-party code under vendor/, not judged: %d findings of blood lint" % vendored)
    return rows, hidden


def suppressions(files):
    rows = []
    for path, lines in files.items():
        for number, line in enumerate(lines, 1):
            if "ignore" not in line:
                continue
            for pattern, group in ((IGNORE, 2), (BANDAGE_IGNORE, 1)):
                m = pattern.search(line)
                if m:
                    if not m[group]:
                        stop("%s:%d suppresses a finding without `-- reason`" % (path, number))
                    rows.append(("suppression", path, number, path, line.strip()))
    return rows


def lint_key(row):
    return "\t".join((row[0], row[1], row[3]))


def read_lint():
    old = {}
    with open(LINT, encoding="utf-8") as f:
        for line in f:
            if line.strip() and not line.startswith("#"):
                count, key = line.rstrip("\n").split("\t", 1)
                old[key] = int(count)
    return old


def write_lint(counts):
    with open(LINT, "w", encoding="utf-8") as f:
        f.write("# Findings of `blood lint` that are still to be worked off: count, rule, file, definition. See tools/e2e/quality.sh.\n")
        for key in sorted(counts):
            f.write("%d\t%s\n" % (counts[key], key))


def package(path):
    return "/".join(path.split("/")[:2])


def table(title, pairs):
    rules = collections.defaultdict(collections.Counter)
    for rule, path in pairs:
        rules[rule][package(path)] += 1
    print("%s: %d" % (title, len(pairs)))
    for rule, where in sorted(rules.items(), key=lambda x: -sum(x[1].values())):
        print("  %6d %-26s %s" % (sum(where.values()), rule, ", ".join("%s %d" % p for p in where.most_common(3))))


def main():
    if MODE not in ("gate", "lower", "accept"):
        stop("say gate, lower or accept, not " + MODE)
    if not os.path.isfile("workspace.blood"):
        stop("run this from blood/")
    os.makedirs(OUT, exist_ok=True)
    start = time.time()
    files, where = sources()
    summary, found = run_bandage()
    if summary["files"] < len(files):
        stop("bandage read %d files of %d" % (summary["files"], len(files)))
    middle = time.time()
    rows, hidden = run_lint(files, where)
    marked = suppressions(files)
    now = collections.Counter(map(lint_key, rows))
    print("read %d files; bandage %.1f s, blood lint %.1f s" % (summary["files"], middle - start, time.time() - middle))

    # Several findings can share an id (a clone of three lines inside a clone of five); their weights add up.
    by_id, fresh = {}, collections.Counter()
    for f in found:
        by_id.setdefault(f["id"], f)
        fresh[f["id"]] += f["weight"]
    if MODE == "accept":
        with open(BANDAGE, "w") as f:
            json.dump({"tool": "bandage", "version": 1, "findings": dict(sorted(fresh.items()))}, f, indent=2)
            f.write("\n")
        write_lint(now)
        print("recorded %d findings of bandage and %d of blood lint" % (len(found), sum(now.values())))
        return
    for name in (BANDAGE, LINT):
        if not os.path.isfile(name):
            stop(name + " is missing, so a new finding cannot be told from an old one")
    with open(BANDAGE) as f:
        kept = json.load(f)["findings"]
    old = read_lint()
    if MODE == "lower":
        less = {i: min(w, fresh[i]) for i, w in kept.items() if i in fresh}
        with open(BANDAGE, "w") as f:
            json.dump({"tool": "bandage", "version": 1, "findings": less}, f, indent=2)
            f.write("\n")
        lower = {k: min(n, now[k]) for k, n in old.items() if now[k]}
        write_lint(lower)
        print("bandage baseline %d -> %d, lint baseline %d -> %d" % (len(kept), len(less), sum(old.values()), sum(lower.values())))
        return

    table("bandage, still to work off", [(f["rule"], f["path"]) for f in found])
    table("blood lint, still to work off", [(r[0], r[1]) for r in rows])
    print("suppressed with a reason: %d by lint-ignore, %d by bandage-ignore-next-line" % (hidden, summary["suppressed"]))
    gone = sum(1 for i in kept if i not in fresh), sum(n - min(n, now[k]) for k, n in old.items())
    for r in marked:
        print("  %s:%d  %s" % (r[1], r[2], r[4][:200]))
    if any(gone):
        print("gone since the baselines: %d of bandage, %d of blood lint; `quality.sh lower` takes them out" % gone)
    new = []
    # Blood compiles a use of a package that the manifest does not name, and does not check capabilities for it.
    escaped = {f["id"]: f for f in found if f["rule"] == "unlisted-dependency"}
    for f in escaped.values():
        new.append("bandage unlisted-dependency  %s:%d  %s; an unlisted package escapes capability checks, so no baseline or reason covers it" % (f["path"], f["line"], f["message"]))
    for i, f in sorted(by_id.items()):
        if i not in escaped and fresh[i] > kept.get(i, 0):
            worse = " (was %d, is %d)" % (kept[i], fresh[i]) if i in kept else ""
            new.append("bandage %s  %s:%d  %s: %s%s" % (f["rule"], f["path"], f["line"], f["name"], f["message"], worse))
    left = {k: n - old.get(k, 0) for k, n in now.items() if n > old.get(k, 0)}
    for r in sorted(rows, key=lambda r: (r[1], r[2])):
        k = lint_key(r)
        if k in left:
            extra = left.pop(k)
            new.append("lint %s  %s:%d  %s: %s%s" % (r[0], r[1], r[2], r[3], r[4][:200], " (%d more than the baseline in this definition)" % extra if extra > 1 or k in old else ""))
    with open(os.path.join(OUT, "new.txt"), "w") as f:
        f.write("".join(n + "\n" for n in new))
    if new:
        print("\nNEW findings:")
        for n in new[:120]:
            print("  " + n)
        if len(new) > 120:
            print("  and %d more in %s/new.txt" % (len(new) - 120, OUT))
        stop("%d new findings; fix them, or give a reason on the line above (never for a swallowed failure on the show thread or in saving code)" % len(new))
    print("PASS quality: no new finding of either tool")


main()
