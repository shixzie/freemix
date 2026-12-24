"""A TCP link with a chosen speed: omt_link.py LISTEN TARGET KBIT [LIFE_MS]
Stands in for `tc netem`, which small kernels lack. Holds at most 32 KiB, so
what queues, queues at the sender. With LIFE_MS every connection is cut after
that long. Prints one line for each connection."""
import socket, sys, threading, time

listen, target, kbit = int(sys.argv[1]), int(sys.argv[2]), int(sys.argv[3])
life = int(sys.argv[4]) / 1000 if len(sys.argv) > 4 else None


def carry(a, b, slow, end):
    due = time.monotonic()
    try:
        while end is None or time.monotonic() < end:
            a.settimeout(0.05)
            try:
                data = a.recv(8192)
            except socket.timeout:
                continue
            if not data:
                break
            b.settimeout(None)
            b.sendall(data)
            if slow:
                due = max(due, time.monotonic() - 0.02) + len(data) * 8 / (kbit * 1000)
                time.sleep(max(0, due - time.monotonic()))
    except OSError:
        pass
    for s in (a, b):
        try:
            s.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass


def serve(client):
    server = socket.socket()
    server.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 16384)
    try:
        server.connect(("127.0.0.1", target))
    except OSError:
        client.close()
        return
    end = time.monotonic() + life if life else None
    back = threading.Thread(target=carry, args=(client, server, False, end))
    back.start()
    carry(server, client, True, end)
    back.join()
    client.close()
    server.close()


door = socket.socket()
door.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
door.bind(("127.0.0.1", listen))
door.listen(64)
print("ready", flush=True)
while True:
    one, _ = door.accept()
    print("connection", flush=True)
    threading.Thread(target=serve, args=(one,), daemon=True).start()
