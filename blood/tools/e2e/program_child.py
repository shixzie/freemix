"""Runs programs with `freemix-cli code` and `mcp`, and does to their processes what can go wrong."""
import json
import os
import signal
import subprocess
import sys
import tempfile
import time

CLI = os.path.abspath(sys.argv[1])
HOME = tempfile.mkdtemp(prefix="fm-program-", dir=os.environ.get("FM_WORK"))
ENV = {"PATH": os.environ["PATH"], "HOME": HOME, "FREEMIX_CONTROL_TOKEN": "secret-token-of-this-test"}
# Nobody listens there. A program that calls nothing needs no daemon.
CONTROL = ["--control", "127.0.0.1:1"]
# Busy for a second and a half with few steps, so that the time is what it uses up.
SPIN = "const s = 'x'.repeat(1000000); const end = Date.now() + 1500; while (Date.now() < end) s.indexOf('y'); return 'done'"
failed = 0


def check(name, good, seen=""):
    global failed
    print(("ok   " if good else "FAIL ") + name + ("" if good else f": {str(seen)[:600]}"), flush=True)
    failed += not good


def start(code):
    return subprocess.Popen([CLI, "code", *CONTROL, "--eval", code], env=ENV, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)


def run(code):
    out, err = start(code).communicate(timeout=60)
    return out + err


def children(pid):
    found = []
    for name in os.listdir("/proc"):
        if name.isdigit():
            try:
                with open(f"/proc/{name}/stat") as f:
                    if int(f.read().rsplit(")", 1)[1].split()[1]) == pid:
                        found.append(int(name))
            except (OSError, IndexError):
                pass
    return found


def child_of(pid):
    """The program's process, once it has given up its rights."""
    for _ in range(400):
        for one in children(pid):
            try:
                with open(f"/proc/{one}/cmdline") as f:
                    words = f.read().split("\0")
                with open(f"/proc/{one}/status") as f:
                    status = f.read()
            except OSError:
                continue
            if "run-program" in words and "Seccomp:\t2" in status:
                return one, words, status
        time.sleep(0.005)
    raise SystemExit("FAIL no process for the program was seen")


check("a program ends with its value", '"result":2' in run("return 1 + 1"))
check("an endless loop ends in words", "code_limit" in run("while (true) {}"))
for name, code in {
    "an array that grows": "const a = []; for (;;) a.push('x'.repeat(1000) + a.length)",
    "a string that doubles": "let s = 'x'; for (;;) s += s",
    "deep recursion": "const f = n => f(n + 1) + 1; f(0)",
    "a million promises": "const p = []; for (;;) p.push(Promise.resolve(p.length))",
    "garbage in a loop": "for (;;) { new Array(100000).fill(1).map(x => ({ x })) }",
    "a nested array to JSON": "let a = []; for (let i = 0; i < 200000; i++) a = [a]; return JSON.stringify(a)",
    "a slow pattern": "return /^(a+)+$/.test('a'.repeat(40) + 'b')",
}.items():
    answer = run(code)
    try:
        good = bool(json.loads(answer).get("code"))
    except ValueError:
        good = False
    check(f"{name} ends in words", good, answer)

p = start(SPIN)
pid, words, status = child_of(p.pid)
with open(f"/proc/{pid}/environ") as f:
    # The mark by which freemix.process knows its own children.
    environ = [v for v in f.read().split("\0") if v and not v.startswith("FREEMIX_CHILD=")]
files = sorted(int(n) for n in os.listdir(f"/proc/{pid}/fd"))
check("its command line has no program and no key", len([w for w in words if w]) == 3, words)
check("its environment is empty", not environ, environ)
check("it has its three pipes and nothing else", files == [0, 1, 2], files)
check("it can get no new rights", "NoNewPrivs:\t1" in status and "CapEff:\t0000000000000000" in status, status)
with open(f"/proc/{pid}/stat") as f:
    nice = int(f.read().rsplit(")", 1)[1].split()[16])
check("it steps back for other programs", nice == 10, nice)
out, err = p.communicate(timeout=30)
check("it finishes its work", '"result":"done"' in out, out + err)
check("no process is left", not os.path.exists(f"/proc/{pid}"))

p = start(SPIN)
os.kill(child_of(p.pid)[0], signal.SIGKILL)
out, err = p.communicate(timeout=30)
check("a killed process is told", "signal 9" in out + err and "code_failed" in out + err, out + err)

p = start(SPIN)
pid = child_of(p.pid)[0]
os.kill(pid, signal.SIGSTOP)
began = time.time()
out, err = p.communicate(timeout=60)
check("a process that hangs is ended and told", "code_limit" in out + err and time.time() - began < 20, out + err)
check("the hanging process is gone", not os.path.exists(f"/proc/{pid}"))

p = start(SPIN)
pid = child_of(p.pid)[0]
p.kill()
p.wait()
time.sleep(1.0)
check("it does not outlive its parent", not os.path.exists(f"/proc/{pid}"))

# One server, and the program of one request is killed: the server and the next program go on.
p = subprocess.Popen([CLI, "mcp", *CONTROL], env=ENV, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)


def ask(number, method, params):
    p.stdin.write(json.dumps({"jsonrpc": "2.0", "id": number, "method": method, "params": params}) + "\n")
    p.stdin.flush()


def answer(number):
    while True:
        line = p.stdout.readline()
        if not line:
            return "the server ended"
        if json.loads(line).get("id") == number:
            return line


ask(1, "initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test", "version": "1"}})
answer(1)
p.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
ask(2, "tools/call", {"name": "execute", "arguments": {"code": SPIN}})
os.kill(child_of(p.pid)[0], signal.SIGKILL)
seen = answer(2)
check("the server tells of a killed program", "signal 9" in seen, seen)
ask(3, "tools/call", {"name": "execute", "arguments": {"code": "return 40 + 2"}})
seen = answer(3)
check("the server runs the next program", "42" in seen, seen)
p.stdin.close()
p.wait(timeout=10)

by_hand = subprocess.run([CLI, "run-program"], env=ENV, stdin=subprocess.DEVNULL, capture_output=True, text=True)
check("the word alone runs nothing", by_hand.returncode == 2, by_hand)
print("failed", failed)
sys.exit(1 if failed else 0)
