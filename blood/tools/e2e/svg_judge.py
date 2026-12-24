"""Compares freemix-svg-probe with rsvg-convert. Usage: svg_judge.py TESTS.blood PROBE WORK

Two scan converters never agree on every edge pixel, so a drawing passes when
the mean difference of all channels is at most MEAN of 255, and at most EDGE of
the pixels differ by more than LOUD in some channel. Colors are compared
multiplied by opacity, so that what is clear has no color to differ in.
"""
import re
import struct
import subprocess
import sys
import zlib

MEAN, LOUD, EDGE, QUIET = 0.5, 24, 0.005, 4


def read_png(path, w, h):
    """The pixels of an 8-bit RGBA PNG without interlacing."""
    data = open(path, "rb").read()
    at, packed = 8, b""
    while at < len(data):
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + size]
        if kind == b"IHDR" and struct.unpack(">IIBBBBB", body) != (w, h, 8, 6, 0, 0, 0):
            sys.exit(f"{path}: not an 8-bit RGBA picture of {w}x{h}")
        if kind == b"IDAT":
            packed += body
        at += 12 + size
    raw, stride, above, out = zlib.decompress(packed), w * 4, bytearray(w * 4), bytearray()
    for y in range(h):
        kind, line = raw[y * (stride + 1)], bytearray(raw[y * (stride + 1) + 1:(y + 1) * (stride + 1)])
        for x in range(stride):
            a = line[x - 4] if x >= 4 else 0
            b, c = above[x], above[x - 4] if x >= 4 else 0
            if kind == 1:
                line[x] = (line[x] + a) & 255
            elif kind == 2:
                line[x] = (line[x] + b) & 255
            elif kind == 3:
                line[x] = (line[x] + (a + b) // 2) & 255
            elif kind == 4:
                near = min((abs(b - c), 0, a), (abs(a - c), 1, b), (abs(a + b - 2 * c), 2, c))[2]
                line[x] = (line[x] + near) & 255
        out += line
        above = line
    return premultiplied(out)


def premultiplied(pixels):
    out = bytearray(pixels)
    for i in range(0, len(out), 4):
        for k in range(i, i + 3):
            out[k] = (out[k] * out[i + 3] + 127) // 255
    return bytes(out)


def moved_right(pixels, w):
    stride = w * 4
    return b"".join(pixels[y + stride - 4:y + stride] + pixels[y:y + stride - 4] for y in range(0, len(pixels), stride))


def measure(ours, theirs):
    diff = [abs(a - b) for a, b in zip(ours, theirs)]
    worst = [max(diff[i:i + 4]) for i in range(0, len(diff), 4)]
    return sum(diff) / len(diff), sum(v > LOUD for v in worst) / len(worst), max(worst)


def places(ours, theirs, w, h):
    """The worst cells of a 12 by 8 grid: where, how many pixels differ, and one of them."""
    cells = {}
    for i in range(0, len(ours), 4):
        d = max(abs(a - b) for a, b in zip(ours[i:i + 4], theirs[i:i + 4]))
        if d > QUIET:
            x, y = i // 4 % w, i // 4 // w
            c = cells.setdefault((x * 12 // w, y * 8 // h), [0, 0, None])
            c[0] += 1
            if d > c[1]:
                c[1:] = d, f"({x},{y}) {tuple(ours[i:i + 4])} not {tuple(theirs[i:i + 4])}"
    return "; ".join(f"{n}: {t}" for n, _, t in sorted(cells.values(), key=lambda c: -c[0])[:6])


def good(m):
    return m[0] <= MEAN and m[1] <= EDGE


def main():
    probe, work, fonts, *sources = sys.argv[1:]
    text = "".join(open(source, encoding="utf-8").read() for source in sources)
    drawings = re.findall(r'const SE_(\w+): str = """\n(.*?)"""', text, re.S)
    if len(drawings) < 10:
        sys.exit("the drawings were not found")
    bad = 0
    for name, svg in drawings:
        path = f"{work}/{name}.svg"
        open(path, "w", encoding="utf-8").write(svg)
        root = re.search(r'viewBox="0 0 (\d+) (\d+)"', svg)
        for scale in (1, 3):
            w, h = int(root[1]) * scale, int(root[2]) * scale
            said = subprocess.run([probe, path, f"{work}/{name}.rgba", str(w), str(h), "DejaVu Sans", f"{fonts}/DejaVuSans.ttf", f"{fonts}/DejaVuSans-Bold.ttf"], capture_output=True, text=True)
            if said.returncode:
                sys.exit(f"{name}: {said.stderr.strip()}")
            # A font the machine lacks is replaced by the same other font on both sides.
            losses = [line for line in said.stdout.splitlines() if not line.startswith("elements=") and "font" not in line.lower()]
            subprocess.run(["rsvg-convert", "-w", str(w), "-h", str(h), "-o", f"{work}/{name}.png", path], check=True)
            ours = premultiplied(open(f"{work}/{name}.rgba", "rb").read())
            theirs = read_png(f"{work}/{name}.png", w, h)
            if len(ours) != len(theirs):
                sys.exit(f"{name}: {len(ours)} bytes instead of {len(theirs)}")
            m = measure(ours, theirs)
            # The limits must notice a drawing that is one pixel out of place.
            moved = measure(moved_right(ours, w), theirs)
            ok = good(m) and not losses and not good(moved)
            bad += not ok
            print(f"{'ok  ' if ok else 'FAIL'} {name} {w}x{h}: mean {m[0]:.3f}/255, {m[1]:.3%} of pixels over {LOUD}, worst {m[2]}"
                  f" (one pixel off: mean {moved[0]:.3f}, {moved[1]:.3%}){' '.join([''] + losses)}")
            if not good(m):
                print(f"     {places(ours, theirs, w, h)}")
    sys.exit(1 if bad else 0)


if __name__ == "__main__":
    main()
