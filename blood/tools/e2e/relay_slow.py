#!/usr/bin/python3 -I
"""relay_slow.py TARGET_PORT PORT_FILE RATE_FILE [LATE_MS]: a slow or distant network.

Forwards TCP on loopback. Towards the studio it passes RATE_FILE's megabits a
second (0: all it can) through a 64 KiB queue, like a small router. Both ways everything comes LATE_MS late, 5 without a word."""
import collections, os, select, socket, sys, threading, time

target, port_file, rate_file = int(sys.argv[1]), sys.argv[2], sys.argv[3]
QUEUE, LATE = 65536, float(sys.argv[4] if len(sys.argv) > 4 else 5) / 1000
door = socket.socket()
door.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 32768)
door.bind(("127.0.0.1", 0)); door.listen(8)
with open(port_file + ".new", "w") as f: f.write(str(door.getsockname()[1]))
os.rename(port_file + ".new", port_file)

def rate():
    try: return float(open(rate_file).read() or 0) * 125000
    except (OSError, ValueError): return 0

def back(a, b):
    held = collections.deque()
    try:
        while True:
            now = time.monotonic()
            while held and held[0][0] <= now: b.sendall(held.popleft()[1])
            wait = max(0, held[0][0] - time.monotonic()) if held else 0.5
            if not select.select([a], [], [], wait)[0]: continue
            data = a.recv(65536)
            if not data: break
            held.append((time.monotonic() + LATE, data))
    except OSError: pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass

def up(a, b):
    held, size, speed, looked, free = collections.deque(), 0, rate(), time.monotonic(), time.monotonic()
    try:
        while True:
            now = time.monotonic()
            if now - looked > 0.1: speed, looked = rate(), now
            # What is on its way is not in the queue.
            limit = QUEUE + int(speed * LATE) if speed else 16 << 20
            while held and held[0][0] <= now:
                data = held.popleft()[1]; size -= len(data); b.sendall(data)
            wait = max(0, held[0][0] - time.monotonic()) if held else 0.05
            if size >= limit: time.sleep(min(wait, 0.05)); continue
            if not select.select([a], [], [], min(wait, 0.05))[0]: continue
            data = a.recv(8192 if speed else 262144)
            if not data: break
            now = time.monotonic()
            free = max(free, now) + (len(data) / speed if speed else 0)
            held.append((free + LATE, data)); size += len(data)
    except OSError: pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass

while True:
    near, _ = door.accept()
    try: far = socket.create_connection(("127.0.0.1", target))
    except OSError: near.close(); continue
    for s in (near, far): s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
    threading.Thread(target=up, args=(near, far), daemon=True).start()
    threading.Thread(target=back, args=(far, near), daemon=True).start()
