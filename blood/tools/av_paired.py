"""Check a single physical RTC pair test log and its received Annex B stream offline."""
import hashlib
from pathlib import Path
import re
import subprocess
import sys
from typing import NamedTuple


class Picture(NamedTuple):
    stamp: int
    draw: int
    owner: int
    rate: int
    key: bool
    ms: int


def require(condition, message):
    if not condition:
        raise ValueError(message)


def read(path, limit):
    require(path.is_file(), f"expected a regular file: {path}")
    with path.open("rb") as source:
        data = source.read(limit + 1)
    require(0 < len(data) <= limit, f"empty or oversized file: {path}")
    return data


def parse(log):
    test = "freemix.guest_media.RTC pair: connected local peer with optional software and VideoToolbox return"
    result = "ok listed=0 picked=1 executed=1 passed=1 failed=0 skipped=0 refused=0"
    require(log.count(test) == 1 and log.count("pass cases=1") == 1 and
            not re.search(r"(?im)^\s*(?:fail(?:ed|ure)?|panic|error)\b", log) and
            log.count("failed=") == 1 and
            log.rstrip().splitlines()[-1] == result, "expected one passing physical pair test")
    marks = {}
    rows = []
    events = {}
    totals = None
    for line in log.splitlines():
        line = line.strip()
        if not line.startswith("paired "):
            continue
        require(totals is None, "evidence after receiver summary")
        if m := re.fullmatch(r"paired commit stamp=(\d+) frame=(\d+) owner=(\d+) rate=(\d+)", line):
            stamp, draw, owner, rate = map(int, m.groups())
            require(stamp < 2**32 and draw < 1024 and owner < 2**64, "invalid commit")
            require(stamp not in marks and len(marks) < 900, "duplicate or excess commit")
            marks[stamp] = (draw, owner, rate)
        elif m := re.fullmatch(r"paired received stamp=(\d+) key=(true|false) ms=(\d+)", line):
            stamp, key, ms = m.groups()
            stamp = int(stamp)
            require(stamp in marks and len(rows) < 900, "missing commit or excess delivery")
            rows.append(Picture(stamp, *marks[stamp], key == "true", int(ms)))
        elif m := re.fullmatch(r"paired (requested|revoked) at=(\d+)", line):
            name, ms = m.groups()
            require(name not in events, f"duplicate {name}")
            events[name] = len(rows), int(ms)
        elif m := re.fullmatch(r"paired (request|recovery) revision=(\d+) received=(\d+)", line):
            name, revision, count = m.groups()
            require(name not in events and int(count) == len(rows), "wrong feedback revision position")
            events[name] = len(rows), int(revision)
        elif m := re.fullmatch(r"paired hw=(\d+) fallback=(\d+) reports=(\d+) packets=(\d+) drops=(\d+)", line):
            totals = tuple(map(int, m.groups()))
        else:
            raise ValueError(f"malformed evidence: {line[:100]}")
    require(20 <= len(rows) and list(marks) == [r.stamp for r in rows],
            "missing, repeated or reordered deliveries")
    require(list(events) == ["requested", "request", "recovery", "revoked"] and totals,
            "missing feedback or summary")
    return rows, events, totals


def boundary_omissions(rows, first, last, event_ms, start):
    """Classify only missing draws, including when more receipts precede the IDR."""
    before = after = 0
    for i in range(first, last + 1):
        for draw in range(rows[i - 1].draw + 1, rows[i].draw):
            if start + draw * 1000 // 30 < event_ms:
                before += 1
            else:
                after += 1
    return before, after


def validate(rows, events, totals):
    changes = [i for i, r in enumerate(rows) if not i or r.owner != rows[i-1].owner]
    require(len(changes) == 3 and rows[0].owner == rows[-1].owner == 0 and
            all(rows[i].key for i in changes), "expected software/hardware/software keyframes")
    _, hw, sw = changes
    steps = [i for i, r in enumerate(rows) if not i or r.rate != rows[i-1].rate]
    require([rows[i].rate for i in steps] == [500_000, 900_000, 1_500_000, 2_500_000]
            and all(i < hw and rows[i].key for i in steps), "missing software ladder keyframe")
    hardware, fallback, reports, packets, drops = totals
    require(reports > 0 and packets >= len(rows) and drops == 0, "receiver loss or missing reports")
    # The fixture counts only latest-stamp pictures with an empty pacer.
    require(12 <= hardware <= sw - hw and fallback == 8 and fallback <= len(rows) - sw,
            "insufficient or inconsistent hardware/fallback deliveries")
    request, asked = events["requested"]
    revoke, revoked = events["revoked"]
    require(hw + 8 <= request < revoke == sw and not rows[request-1].key,
            "misplaced PLI or revocation")
    recovery = next((i for i in range(request, sw) if rows[i].key), None)
    require(recovery is not None and recovery < sw - 1, "missing hardware recovery before revoke")
    require(events["request"][0] == request and events["recovery"][0] == recovery + 1
            and events["recovery"][1] > events["request"][1], "stale keyframe after feedback")

    # Raw H.264 has no RTP timestamps. Anchor the 90 kHz clock to the first
    # receipt, then reproduce paired_program's 30 fps due time and ReturnSeat.stamp.
    first = rows[0]
    ticks = (first.ms * 90 - first.stamp) % 2**32
    require(ticks % 90 == 0, "unaligned initial RTP timestamp")
    start = first.ms - ticks // 90 - first.draw * 1000 // 30
    require(0 <= start <= rows[-1].ms <= start + 14_000, "outside physical test window")
    duplicates = 0
    omitted = 0
    last = start - 1
    gaps = []
    for i, row in enumerate(rows):
        due = start + row.draw * 1000 // 30
        last = max(due, last + 1)
        require(row.stamp == last * 90 % 2**32 and due <= row.ms, f"bad timestamp at {i}")
        if i:
            prev = rows[i-1]
            gaps.append(row.ms - prev.ms)
            require(gaps[-1] >= 0 and row.draw >= prev.draw, f"reordered picture at {i}")
            omitted += max(0, row.draw - prev.draw - 1)
            if row.draw == prev.draw:
                require(i in steps, f"unexpected duplicate draw at {i}")
                duplicates += 1
    # The probe requests recovery and revocation after draining a picture.
    require(rows[request-1].ms <= asked <= rows[request].ms and
            rows[sw-1].ms <= revoked <= rows[sw].ms and
            asked < rows[recovery].ms <= revoked < rows[sw].ms, "inconsistent feedback timing")
    feedback = boundary_omissions(rows, request, recovery, asked, start)
    fallback_gap = boundary_omissions(rows, sw, sw, revoked, start)
    return dict(frames=len(rows), hardware=sw-hw, fallback=len(rows)-sw,
                software_repeats=duplicates, omitted_draws=omitted, handover_gap_ms=gaps[hw-1],
                omitted_before_feedback=feedback[0], omitted_since_feedback=feedback[1],
                omitted_before_revoke=fallback_gap[0], omitted_since_revoke=fallback_gap[1],
                recovery_gap_ms=gaps[recovery-1], fallback_gap_ms=gaps[sw-1],
                feedback_to_key_ms=rows[recovery].ms-asked, revoke_to_key_ms=rows[sw].ms-revoked,
                max_gap_ms=max(gaps))


def decode(data, expected, keys_only=False):
    # Select on decoder metadata to independently check the receiver's key flags.
    select = "select=key," if keys_only else ""
    raw = subprocess.run([
        "ffmpeg", "-nostdin", "-v", "error", "-xerror", "-threads", "2",
        "-hwaccel", "none", "-f", "h264", "-i", "pipe:0", "-filter_threads", "1",
        "-vf", select + "scale=160:90:flags=neighbor,format=gray",
        "-fps_mode", "passthrough", "-frames:v", str(len(expected) + 1),
        "-threads", "1", "-f", "rawvideo", "pipe:1"
    ], input=data, stdout=subprocess.PIPE, timeout=30, check=True).stdout
    size = 160 * 90
    kind = "keyframe" if keys_only else "picture"
    require(len(raw) == len(expected) * size, f"decoded {kind} count mismatch")
    for i, draw in enumerate(expected):
        bits = [raw[i * size + 4 * 160 + 8 + 16 * k] for k in range(10)]
        require(all(v < 60 or v > 195 for v in bits), f"ambiguous label on {kind} {i}")
        actual = sum((v > 127) << k for k, v in enumerate(bits))
        require(actual == draw, f"{kind} {i}: decoded {actual}, expected {draw}")


def main(log, stream):
    rows, events, totals = parse(read(log, 1024 * 1024).decode())
    metrics = validate(rows, events, totals)
    data = read(stream, 16 * 1024 * 1024)
    decode(data, [r.draw for r in rows])
    decode(data, [r.draw for r in rows if r.key], keys_only=True)
    print("PASS", *(f"{k}={v}" for k, v in metrics.items()), "sha256=" + hashlib.sha256(data).hexdigest())


if __name__ == "__main__":
    if len(sys.argv) != 3:
        sys.exit("usage: python3 tools/av_paired.py LOG STREAM")
    try:
        main(Path(sys.argv[1]), Path(sys.argv[2]))
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        sys.exit(f"FAIL: {error}")
