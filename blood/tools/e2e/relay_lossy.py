#!/usr/bin/python3 -I
"""relay_lossy.py FAR_NAMESPACE SETTING_FILE: a long way that loses packets, for relay_lossy.sh. Linux, root.

Two network devices, 10.77.0.1 here and 10.77.0.2 in the namespace, and this program carries the packets between
them. SETTING_FILE holds `ONE_WAY_MS JITTER_MS LOSS_PERCENT`, read again twice a second. Real packets are lost, so the
systems' own TCP repeats them and slows down as it would between two cities. Packets keep their order."""
import collections, fcntl, os, random, select, struct, subprocess, sys, time

far, setting = sys.argv[1:3]


def device(name):
    fd = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
    fcntl.ioctl(fd, 0x400454CA, struct.pack("16sH22x", name.encode(), 0x1001))  # TUNSETIFF, IFF_TUN | IFF_NO_PI
    return fd


def run(*words): subprocess.run(words, check=True)


here, there = device("near0"), device("far0")
run("ip", "link", "set", "far0", "netns", far)
for ns, dev, at in (([], "near0", "10.77.0.1/24"), (["ip", "netns", "exec", far], "far0", "10.77.0.2/24")):
    run(*ns, "ip", "address", "add", at, "dev", dev)
    run(*ns, "ip", "link", "set", dev, "mtu", "1500", "txqueuelen", "10000", "up")

QUEUE = 20000
ways = {here: (there, collections.deque()), there: (here, collections.deque())}
late = jitter = loss = 0.0
looked, seen, lost = 0.0, 0, 0
print("carrying", flush=True)
while True:
    now = time.monotonic()
    if now - looked > 0.5:
        looked = now
        try: late, jitter, loss = (float(x) for x in open(setting).read().split())
        except (OSError, ValueError): pass
    wait = 0.1
    for out, held in ways.values():
        while held and held[0][0] <= now:
            data = held.popleft()[1]
            try: os.write(out, data)
            except OSError: pass
        if held: wait = min(wait, held[0][0] - now)
    for fd in select.select(list(ways), [], [], max(wait, 0))[0]:
        held = ways[fd][1]
        for _ in range(64):
            try: data = os.read(fd, 2048)
            except OSError: break
            seen += 1
            if random.random() * 100 < loss or len(held) >= QUEUE:
                lost += 1
                continue
            due = time.monotonic() + max(0, late + random.uniform(-jitter, jitter)) / 1000
            held.append((max(due, held[-1][0] if held else 0), data))
