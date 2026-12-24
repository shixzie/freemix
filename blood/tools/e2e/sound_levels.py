"""FILE CHANNELS EXPECTED: which of the tones 300, 350 .. 1850 Hz are on each channel of raw 48 kHz f32, and how loud.

EXPECTED is Python, {channel: {tone in Hz: amplitude}}. For audio_patch.sh and monitor_daemon.sh."""
import array, math, sys
path, n, want = sys.argv[1], int(sys.argv[2]), eval(sys.argv[3])
a = array.array('f'); d = open(path, 'rb').read(); a.frombytes(d[:len(d) // (4 * n) * 4 * n])
frames = len(a) // n
if frames < 40000: sys.exit('  only %d frames in %s' % (frames, path))
bad, line = [], []
N = 24000                                                # half a second near the end, in a Hann window
win = [(1 - math.cos(2 * math.pi * i / N)) / N * 2 for i in range(N)]
def at(x, f):
    w = 2 * math.pi * f / 48000
    return math.hypot(sum(v * math.sin(w * i) for i, v in enumerate(x)), sum(v * math.cos(w * i) for i, v in enumerate(x)))
for c in range(n):
    x = [v * w for v, w in zip(a[c::n][frames - 4800 - N:frames - 4800], win)]
    seen, said = {}, []
    if any(x):
        for f in range(300, 1900, 50):
            v = at(x, f)
            if v < 0.0005: continue
            # The queues follow the device's clock, so a tone may be up to 3 Hz from its number.
            v, off = max((at(x, f + d / 4), d / 4) for d in range(-12, 13))
            if v > 0.001: seen[f] = v; said.append('%d%sHz %.3f' % (f, '%+.2f' % off if off else '', v))
    line.append('%d:%s' % (c, '+'.join(said) or '-'))
    for f in set(seen) | set(want.get(c, {})):
        w = want.get(c, {}).get(f, 0.0)
        if abs(seen.get(f, 0.0) - w) > max(0.001, w * 0.03): bad.append((c, f, round(seen.get(f, 0.0), 4), w))
print('   %d frames; %s' % (frames, ' | '.join(line)))
if bad: sys.exit('  wrong (channel, Hz, level, expected): %s' % bad[:8])
