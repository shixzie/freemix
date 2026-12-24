# A pointer device for a wlroots compositor (wlr-virtual-pointer), plugged in until this process ends.
# usage: portal_pointer.py SOCKET X Y WIDTH HEIGHT
import socket, struct, sys, time

def text(s):
    b = s.encode() + b"\0"
    return struct.pack("<I", len(b)) + b + b"\0" * (-len(b) % 4)

def call(obj, op, body=b""):
    s.sendall(struct.pack("<II", obj, (8 + len(body)) << 16 | op) + body)

s = socket.socket(socket.AF_UNIX); s.connect(sys.argv[1])
x, y, w, h = map(int, sys.argv[2:])
call(1, 1, struct.pack("<I", 2)); call(1, 0, struct.pack("<I", 3))      # registry, sync
data = b""; manager = None; done = False
while not done:
    data += s.recv(65536)
    while len(data) >= 8:
        obj, word = struct.unpack_from("<II", data); n = word >> 16
        if len(data) < n: break
        if obj == 2 and word & 0xffff == 0:
            name, size = struct.unpack_from("<II", data, 8); kind = data[16:16 + size - 1].decode()
            if kind == "zwlr_virtual_pointer_manager_v1": manager = name
        done = done or obj == 3
        data = data[n:]
call(2, 0, struct.pack("<I", manager) + text("zwlr_virtual_pointer_manager_v1") + struct.pack("<II", 1, 4))
call(4, 0, struct.pack("<II", 0, 5))
t = 0
while True:
    call(5, 1, struct.pack("<IIIII", t, x + t // 100 % 2, y, w, h)); call(5, 4)    # motion_absolute, frame
    t += 100; time.sleep(0.1)
