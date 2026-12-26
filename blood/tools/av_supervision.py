"""Exercise the real probe's startup and write deadlines with disposable siblings."""
import inspect
import os
from pathlib import Path
import shutil
import signal
import struct
import subprocess
import sys
import tempfile
import time


def sibling(case, pidfile):
    assert Path.cwd() == Path("/")
    signal.signal(signal.SIGTERM, signal.SIG_IGN)
    pidfile.write_text(str(os.getpid()))
    if case == "bad":
        os.write(1, bytes(28))
    if case == "blocked":
        os.write(1, struct.pack("<4sBBHIQQ", b"FMVT", 1, 3, 0, 0, 0, 0))
    # Exit independently even if the supervisor itself fails.
    time.sleep(18)


def exercise(probe, case):
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        local = root / "freemix-av-probe"
        shutil.copy2(probe, local)
        pidfile = root / "pid"
        worker = root / "freemix-av-worker"
        worker.write_text(f"#!{sys.executable}\nimport os, signal, struct, time\n"
                          "from pathlib import Path\n" + inspect.getsource(sibling) +
                          f"\nsibling({case!r}, Path({str(pidfile)!r}))\n")
        worker.chmod(0o700)
        start = time.monotonic()
        result = subprocess.run([local, "--managed", root], stdin=subprocess.DEVNULL,
                                capture_output=True, timeout=12)
        elapsed = time.monotonic() - start
        assert result.returncode == 4, (case, result.returncode, result.stderr)
        assert pidfile.exists(), result.stderr
        try:
            os.kill(int(pidfile.read_text()), 0)
        except ProcessLookupError:
            pass
        else:
            raise AssertionError(f"{case}: child still present")
        assert not any((root / f"managed.{suffix}").exists() for suffix in ("h264", "rtp", "packets"))
        if case == "bad":
            assert b"invalid worker response" in result.stderr, result.stderr
        else:
            assert b"worker deadline" in result.stderr and elapsed >= 5, (elapsed, result.stderr)
        print(f"PASS {case}: refused, child gone, no encoded output ({elapsed:.3f}s)")


if __name__ == "__main__":
    if not __debug__ or len(sys.argv) != 2:
        sys.exit("usage: python3 tools/av_supervision.py PROBE (assertions required)")
    for fault in ("bad", "startup", "blocked"):
        exercise(Path(sys.argv[1]).resolve(), fault)
