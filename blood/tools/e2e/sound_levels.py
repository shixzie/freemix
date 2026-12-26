"""FILE CHANNELS EXPECTED [PERCENT]: which of the tones 300, 350 .. 1850 Hz are on each channel of raw 48 kHz f32, and how loud.

EXPECTED is Python, {channel: {tone in Hz: amplitude}}.
PERCENT is how far a tone may be from its number, for sound that went through a queue which follows a device's clock:
the output patch corrects by up to 0.5 %. Without it a tone is searched 3 Hz to each side.
Tested by tools/ci/test_sound_levels.py."""
import array, functools, math, operator, sys
path, n, want = sys.argv[1], int(sys.argv[2]), eval(sys.argv[3])
percent = float(sys.argv[4]) if len(sys.argv) > 4 else None
a = array.array('f'); d = open(path, 'rb').read(); a.frombytes(d[:len(d) // (4 * n) * 4 * n])
frames = len(a) // n
if frames < 40000: sys.exit('  only %d frames in %s' % (frames, path))
bad, line = [], []
N = 24000                                                # half a second near the end, in a Hann window
win = [(1 - math.cos(2 * math.pi * i / N)) / N * 2 for i in range(N)]
@functools.lru_cache(maxsize=400)
def wave(f):
    w = 2 * math.pi * f / 48000
    return array.array('d', (math.sin(w * i) for i in range(N))), array.array('d', (math.cos(w * i) for i in range(N)))
def at(x, f): return math.hypot(*(sum(map(operator.mul, x, part)) for part in wave(f)))
def look(x, f):
    """The level of the tone near f and how far off it is, or None."""
    if percent is None:
        if at(x, f) < 0.0005: return None
        return max((at(x, f + d / 4), d / 4) for d in range(-12, 13))
    # The window tells 2 Hz apart, so a tone 4 Hz away leaves nothing at f itself: look every 2 Hz first.
    most = f * percent / 100; k = max(1, math.ceil(most / 2)); step = most / k
    v, near = max((at(x, f + i * step), i * step) for i in range(-k, k + 1))
    if v < 0.0005: return None
    m = math.ceil(step * 4)
    return max((at(x, f + d), d) for d in (min(most, max(-most, near + j / 4)) for j in range(-m, m + 1)))
for c in range(n):
    x = [v * w for v, w in zip(a[c::n][frames - 4800 - N:frames - 4800], win)]
    seen, said = {}, []
    if any(x):
        for f in range(300, 1900, 50):
            found = look(x, f)
            if found is None: continue
            v, off = found
            if v > 0.001: seen[f] = v; said.append('%d%sHz %.3f' % (f, '%+.2f' % off if off else '', v))
    line.append('%d:%s' % (c, '+'.join(said) or '-'))
    for f in set(seen) | set(want.get(c, {})):
        w = want.get(c, {}).get(f, 0.0)
        if abs(seen.get(f, 0.0) - w) > max(0.001, w * 0.03): bad.append((c, f, round(seen.get(f, 0.0), 4), w))
print('   %d frames; %s' % (frames, ' | '.join(line)))
if bad: sys.exit('  wrong (channel, Hz, level, expected): %s' % bad[:8])
