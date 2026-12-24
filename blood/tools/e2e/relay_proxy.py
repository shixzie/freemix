"""relay_proxy.py TARGET_PORT PORT_FILE COPY FLIP: what someone on the wire can do.

Forwards TCP on loopback, keeps the first 4 MiB in COPY, and once the file FLIP
exists changes one byte on its way to the studio and removes the file."""
import os, socket, sys, threading

target, port_file, copy, flip = int(sys.argv[1]), *sys.argv[2:]
door = socket.create_server(("127.0.0.1", 0))
with open(port_file + ".new", "w") as f: f.write(str(door.getsockname()[1]))
os.rename(port_file + ".new", port_file)
kept, lock = open(copy, "wb"), threading.Lock()

def pump(a, b, up):
    try:
        while data := a.recv(65536):
            with lock:
                if kept.tell() < 4 << 20:
                    kept.write(data); kept.flush()
                if up and len(data) > 1000 and os.path.exists(flip):
                    os.remove(flip)
                    data = bytearray(data); data[len(data) // 2] ^= 1
            b.sendall(data)
    except OSError:
        pass
    for s in (a, b):
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass

while True:
    near, _ = door.accept()
    try: far = socket.create_connection(("127.0.0.1", target))
    except OSError:
        near.close(); continue
    threading.Thread(target=pump, args=(near, far, True), daemon=True).start()
    threading.Thread(target=pump, args=(far, near, False), daemon=True).start()
