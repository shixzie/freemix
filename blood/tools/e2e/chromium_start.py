"""The one way in which the scripts of this folder start a Chromium of their own.

It gets a profile and a home for this run only. A root certificate goes into that home, never into the account's,
and a browser without one is started by the same words, so that what refuses and what accepts differ in the root alone.
Shell scripts: python3 -B tools/e2e/chromium_start.py NAME WORD...   becomes that browser, with its folders below $FM_WORK.
"""
import os, pwd, shutil, subprocess, sys

BASE = ["--headless=new", "--no-sandbox", "--disable-gpu", "--no-first-run", "--disable-extensions", "--disable-background-networking",
        "--disable-component-update", "--disable-sync", "--disable-dev-shm-usage"]
# Snap gives its programs the account's own home whatever HOME says, so HOME is set inside the snap.
INSIDE = 'HOME=$1; export HOME; shift; exec "$SNAP/bin/chromium.launcher" "$@"'


def is_snap():
    # /snap/bin/chromium leads to /usr/bin/snap, which on some systems leads on to /usr/lib/snapd/snapd.
    return os.path.basename(os.path.realpath(shutil.which("chromium") or "")) in ("snap", "snapd")


def lacks(work):
    """What a snap cannot do with this folder, or nothing."""
    if is_snap() and os.path.relpath(os.path.abspath(work), pwd.getpwuid(os.getuid()).pw_dir).startswith("."):
        return "NEEDS FM_WORK in a folder of this account's home, not a hidden one, or a Chromium that is no snap"


def prepare(work, name, words, trust=None):
    """New folders for the browser `name`. Gives its profile, the command and the environment."""
    work = os.path.abspath(work)
    profile, home = os.path.join(work, name + ".profile"), os.path.join(work, name + ".home")
    if lacks(work): sys.exit(lacks(work))
    for one in (profile, home): shutil.rmtree(one, ignore_errors=True)
    store = os.path.join(home, ".pki", "nssdb")
    os.makedirs(store)
    if trust:
        # As if the operator had installed it: a trusted root for web sites.
        for step in (["-N", "--empty-password"], ["-A", "-t", "C,,", "-n", "FreeMix", "-i", trust]):
            subprocess.run(["certutil", "-d", "sql:" + store] + step, check=True, capture_output=True)
    first = ["snap", "run", "--shell", "chromium", "-c", INSIDE, "sh", home] if is_snap() else ["chromium"]
    return profile, first + list(words) + ["--user-data-dir=" + profile, "--remote-debugging-port=0"], dict(os.environ, HOME=home)


def start(work, name, words, trust=None, base=BASE):
    """Starts it with `base` and `words` on an empty page. Gives the process, which leads a group of its own, and the profile."""
    profile, command, env = prepare(work, name, base + list(words), trust)
    with open(os.path.join(work, name + ".log"), "ab") as log:
        return subprocess.Popen(command + ["about:blank"], env=env, stdout=subprocess.DEVNULL, stderr=log, start_new_session=True), profile


if __name__ == "__main__":
    if sys.argv[1:] == ["--place"]:
        said = lacks(os.environ["FM_WORK"])
        if said: print(said)
        sys.exit(1 if said else 0)
    _, command, env = prepare(os.environ["FM_WORK"], sys.argv[1], sys.argv[2:])
    os.execvpe(command[0], command, env)
