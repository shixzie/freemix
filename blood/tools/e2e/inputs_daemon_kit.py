"""What the judges of recorded inputs share (inputs_daemon.py, delay_daemon.py)."""
import struct

from schedule_media import beep_times


def runs(pictures):
    """[what, how many pictures] for each unbroken row of equal pictures."""
    out = []
    for p in pictures:
        if out and out[-1][0] == p:
            out[-1][1] += 1
        else:
            out.append([p, 1])
    return out


def smooth(pictures):
    """Whole, and never more than one picture off its step."""
    return all(a and b and 0 <= b[1] - a[1] <= 2 for a, b in zip(pictures, pictures[1:]))


def pulse(frame):
    # A different frame of each half-second. Replaying the sound from before
    # a two-second freeze cannot pass by hitting the next periodic beep.
    return frame % 15 == 2 + (frame // 15 * 3) % 11


def freeze_track(frames):
    """A quiet pilot makes release audible on every frame. Louder pulses identify source time."""
    def block(level):
        cycle = struct.pack("<hh", level, level) * 16 + struct.pack("<hh", -level, -level) * 16
        return cycle * 50  # 1600 stereo samples per 30 Hz picture

    levels = block(640), block(16000)
    return b"".join(levels[pulse(n)] for n in range(frames))


def freeze_offsets(sound, stamps, pictures, first, resume):
    """Sample offsets of the returning pilot and the source pulses, relative to actual picture PTS."""
    def samples(a, b):
        return struct.iter_unpack("<f", sound[a * 4:b * 4])

    # The first held picture can still have sound. Leave one more for AAC transients.
    start = stamps[first + 2]
    if stamps[first - 1] < 0 or stamps[resume + 45] > len(sound) // 4:
        return None, []
    if not any(abs(v) > 0.005 for v, in samples(stamps[first - 1], stamps[first])):
        return None, []
    held = samples(start, stamps[resume + 2])
    edge = next((start + i - stamps[resume] for i, (v,) in enumerate(held) if abs(v) > 0.005), None)
    # Judge an uninterrupted 1.5 s before the next take. Keep clear of the
    # release itself in case it fell in the middle of a pulse.
    if not all(p and p[0] == 9 for p in pictures[resume:resume + 45]):
        return edge, []
    expected = [stamps[i] for i in range(resume + 2, resume + 45) if pulse(pictures[i][1])]
    if not expected:
        return edge, []
    hits = [round(t * 48000) for t in beep_times(sound)]
    heard = [t for t in hits if expected[0] - 2400 <= t <= expected[-1] + 2400]
    return edge, [a - b for a, b in zip(heard, expected)] if len(heard) == len(expected) else []
