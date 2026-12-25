"""What the judges of recorded inputs share (inputs_daemon.py, delay_daemon.py)."""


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
