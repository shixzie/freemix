"""Reads the frames of `boat exec --stream --json` and gives back what the command wrote, and its exit code."""
import json
import sys

code = None
for line in sys.stdin:
    try:
        frame = json.loads(line)
    except ValueError:
        sys.stderr.write(line)
        continue
    kind = frame.get("type")
    if kind in ("stdout", "stderr"):
        out = sys.stdout if kind == "stdout" else sys.stderr
        out.write(frame["data"])
        out.flush()
    elif kind == "exit":
        code = frame["exitCode"] if frame.get("exitCode") is not None else 1
    elif kind not in ("started", "attached"):
        sys.stderr.write(line)
sys.exit(1 if code is None else code)
