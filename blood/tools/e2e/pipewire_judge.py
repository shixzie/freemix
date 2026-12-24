# Measures recorded sound and pictures for the PipeWire scripts. Standard library only.
import array, json, math

def lines(path):
    return [json.loads(l) for l in open(path) if l.strip().startswith('{')]

def floats(path, skip=0):
    a = array.array('f'); d = open(path, 'rb').read(); a.frombytes(d[:len(d) // 8 * 8]); return a[skip * 2:]

def level(samples, freq, rate=48000):
    """Amplitude of one frequency."""
    n = len(samples)
    if n == 0: return 0.0
    c = s = 0.0
    for i, v in enumerate(samples):
        # A Hann window, so a tone that is not a whole number of periods long does not leak.
        w = 1 - math.cos(2 * math.pi * i / n); p = 2 * math.pi * freq * i / rate
        c += v * w * math.cos(p); s += v * w * math.sin(p)
    return 2 * math.hypot(c, s) / n

def steady(channel, count=48000):
    """The last second that holds sound, without a start or an end in it."""
    last = len(channel)
    while last > 0 and channel[last - 1] == 0: last -= 1
    end = max(count, last - 4800)
    return list(channel[end - count:end])

def rms(x): return math.sqrt(sum(v * v for v in x) / max(1, len(x)))

def frames(path, w, h):
    d = open(path, 'rb').read(); n = w * h * 4
    return [d[i * n:(i + 1) * n] for i in range(len(d) // n)]

def pixel(f, w, x, y): i = (y * w + x) * 4; return tuple(f[i:i + 4])

def near(a, b, t=4): return all(abs(x - y) <= t for x, y in zip(a, b))
