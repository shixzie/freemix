"""Assertions for x11_capture.sh, over the probe's JSON lines and pictures."""
import json, sys

def lines(path):
    return [json.loads(l) for l in open(path, encoding="utf-8") if l.startswith("{")]

def ppm(path):
    data = open(path, "rb").read()
    head, size, top, body = data.split(b"\n", 3)
    w, h = map(int, size.split())
    assert head == b"P6" and top == b"255" and len(body) == w * h * 3, "bad picture"
    return w, h, body

def at(p, x, y):
    w, _, b = p
    return tuple(b[(y * w + x) * 3:(y * w + x) * 3 + 3])

def differing(a, b):
    assert a[:2] == b[:2]
    w = a[0]
    return [(i // 3 % w, i // 3 // w) for i in range(0, len(a[2]), 3) if a[2][i:i + 3] != b[2][i:i + 3]]

def frames(rows):
    return [r for r in rows if r["kind"] == "frame"]

RED, GREEN, BLUE, YELLOW = (200, 32, 32), (32, 200, 32), (32, 32, 200), (200, 200, 32)
ROOT = (0x33, 0x66, 0x99)
