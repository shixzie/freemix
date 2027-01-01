"""Run the change pipeline on this computer, in the CI image. Needs Docker, nothing from boat."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import time

HERE = os.path.dirname(os.path.abspath(__file__))
IMAGE = os.path.join(HERE, "image")


class Fail(Exception):
    """This computer cannot run the pipeline."""


def docker(*args, timeout=60, check=True):
    try:
        done = subprocess.run(["docker", *args], capture_output=True, text=True, timeout=timeout)
    except (OSError, subprocess.TimeoutExpired) as error:
        raise Fail("docker %s: %s" % (args[0], error)) from None
    if check and done.returncode:
        raise Fail("docker %s: %s" % (args[0], (done.stderr or done.stdout).strip()[:400]))
    return done


def say(text):
    print(text, file=sys.stderr, flush=True)


def disk():
    usage = shutil.disk_usage("/")
    say("disk /: %.1f GiB free of %.1f GiB" % (usage.free / 2**30, usage.total / 2**30))
    return usage


def memory():
    info = {}
    with open("/proc/meminfo", encoding="utf-8") as file:
        for line in file:
            key, _, rest = line.partition(":")
            info[key] = int(rest.split()[0]) // 1024
    say("memory: %d MiB total, %d MiB available, %d CPUs" % (info.get("MemTotal", 0), info.get("MemAvailable", 0), os.cpu_count() or 0))
    return info


def context(blood, into):
    """The Docker build context that image/build.sh sends to a machine."""
    for name in os.listdir(IMAGE):
        src = os.path.join(IMAGE, name)
        if os.path.isfile(src):
            shutil.copy2(src, os.path.join(into, name))
    lock = os.path.join(into, "lock")
    os.makedirs(os.path.join(lock, "pkgs"))
    os.makedirs(os.path.join(lock, "apps"))
    shutil.copy2(os.path.join(blood, "workspace.blood"), lock)
    shutil.copy2(os.path.join(blood, "package.lock"), lock)
    deps = os.path.join(blood, "pkgs/_deps")
    if os.path.isdir(deps):
        shutil.copytree(deps, os.path.join(lock, "pkgs/_deps"), dirs_exist_ok=True)
    for folder in ("pkgs", "apps", "vendor"):
        root = os.path.join(blood, folder)
        if not os.path.isdir(root):
            continue
        for name in os.listdir(root):
            package = os.path.join(root, name, "package.blood")
            if os.path.isfile(package):
                dest = os.path.join(lock, folder, name)
                os.makedirs(dest, exist_ok=True)
                shutil.copy2(package, dest)


def build(blood, image):
    tag = "freemix-ci:%s" % image
    if docker("image", "inspect", tag, check=False).returncode == 0:
        say("image %s, already here" % tag)
        return tag
    disk()
    work = tempfile.mkdtemp(prefix="fmci-image-")
    try:
        context(blood, work)
        say("building %s" % tag)
        log = os.path.join(work, "build.log")
        with open(log, "w", encoding="utf-8") as file:
            done = subprocess.run(["docker", "build", "--build-arg", "IMAGE_ID=%s" % image, "-t", tag, work],
                                  stdout=file, stderr=subprocess.STDOUT, timeout=3600)
        if done.returncode:
            tail = open(log, encoding="utf-8", errors="replace").read()[-2000:]
            raise Fail("the CI image did not build:\n" + tail)
        docker("builder", "prune", "-af", timeout=120, check=False)
    finally:
        shutil.rmtree(work, ignore_errors=True)
    size = docker("image", "inspect", "-f", "{{.Size}}", tag).stdout.strip()
    say("image %s, %.1f GiB" % (tag, int(size) / 2**30))
    disk()
    return tag


def swap():
    """Swap enough for the quality gate, the daemon build and the whole-tree tests. Boat machines add 16 GiB; GitHub's runner already has a few."""
    want = 16 * 2**30
    have = 0
    if shutil.which("swapon"):
        shown = subprocess.run(["swapon", "--show=SIZE", "--bytes", "--noheadings"], capture_output=True, text=True).stdout
        have = sum(int(line) for line in shown.split() if line.isdigit())
    if have >= want:
        say("swap %.1f GiB, already enough" % (have / 2**30))
        return
    free = shutil.disk_usage("/").free
    size = min(want - have, max(0, free - 20 * 2**30))
    if size < 2 * 2**30:
        say("no extra swap: %.1f GiB free is not enough to spare a swap file" % (free / 2**30))
        return
    path = "/var/tmp/fm-swap"
    try:
        subprocess.run(["sudo", "fallocate", "-l", str(size), path], check=True, capture_output=True)
        subprocess.run(["sudo", "chmod", "600", path], check=True, capture_output=True)
        subprocess.run(["sudo", "mkswap", path], check=True, capture_output=True)
        subprocess.run(["sudo", "swapon", path], check=True, capture_output=True)
        say("swap %.1f GiB more, %.1f GiB in all" % (size / 2**30, (have + size) / 2**30))
    except (OSError, subprocess.CalledProcessError) as error:
        say("no extra swap: %s" % error)


def prepare(blood, image):
    docker("info", timeout=30)
    memory()
    disk()
    swap()
    tag = build(blood, image)
    docker("network", "inspect", "fm", check=False).returncode == 0 or docker("network", "create", "--subnet", "10.201.0.0/24", "fm")
    docker("volume", "inspect", "fm-ws", check=False).returncode == 0 or docker("volume", "create", "fm-ws")
    os.makedirs(os.path.expanduser("~/fm"), exist_ok=True)
    kvm = os.path.exists("/dev/kvm")
    tun = os.path.exists("/dev/net/tun")
    say("devices: kvm %s, tun %s" % ("yes" if kvm else "no", "yes" if tun else "no"))
    if not tun:
        raise Fail("this computer has no /dev/net/tun; the CI image and its scripts need it")
    return tag


def run(folder):
    """Runs onhost.py in this folder and returns the result lines."""
    shutil.copy2(os.path.join(HERE, "onhost.py"), os.path.join(folder, "onhost.py"))
    log = open(os.path.join(folder, "runner.log"), "w", encoding="utf-8")
    child = subprocess.Popen([sys.executable, "-I", "onhost.py", "."], cwd=folder, stdout=log, stderr=subprocess.STDOUT)
    seen = []
    path = os.path.join(folder, "results.jsonl")
    try:
        while True:
            if os.path.isfile(path):
                whole = [line for line in open(path, encoding="utf-8") if line.startswith("{") and line.rstrip().endswith("}")]
                for line in whole[len(seen):]:
                    seen.append(json.loads(line))
            if child.poll() is not None:
                time.sleep(0.2)
                if os.path.isfile(path):
                    whole = [line for line in open(path, encoding="utf-8") if line.startswith("{") and line.rstrip().endswith("}")]
                    for line in whole[len(seen):]:
                        seen.append(json.loads(line))
                return seen
            time.sleep(1)
    finally:
        log.close()
        if child.poll() is None:
            child.terminate()
