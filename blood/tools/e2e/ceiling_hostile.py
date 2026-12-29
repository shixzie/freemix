"""Sound that is made to pass a ceiling, for ceiling_daemon.py and ceiling_outputs.py."""
import math

RATE = 48000


def hostile(rnd, seconds):
    n, low = round(RATE * seconds), 0.0
    noise = []
    for _ in range(n):
        low += (rnd.uniform(-1, 1) - low) * 0.25
        noise.append(max(-1.0, min(1.0, low * 8)))
    f = rnd.uniform(300, 4000)
    return [
        ("a tone at a quarter of the rate, 45 degrees off", [0.99 * math.sin(math.pi / 2 * i + math.pi / 4) for i in range(n)]),
        ("a square wave of 997 Hz", [1.0 if i * 997 / RATE % 1 < 0.5 else -1.0 for i in range(n)]),
        ("a square wave of %.1f Hz" % f, [1.0 if i * f / RATE % 1 < 0.5 else -1.0 for i in range(n)]),
        ("clipped noise", noise),
        ("random samples at full scale", [rnd.choice((-1.0, 1.0)) for _ in range(n)]),
        ("a tone of 19.9 kHz", [math.sin(2 * math.pi * 19900 * i / RATE) for i in range(n)]),
    ]
