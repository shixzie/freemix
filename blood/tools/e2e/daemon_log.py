"""What a running daemon says. It writes its log through a queue, a moment after what a line tells of. So a script that has just had an answer over
HTTP and reads the log once may miss the line. Read it after the daemon has ended, or wait here. Shell scripts have `logged` of lib.sh.
That something is NOT in the log can only be judged after the end."""
import time


def wait(path, *said, limit=20):
    """The log, once it has every one of `said`: words, or a function of the whole text. After `limit` seconds the log as it is then, and
    the caller judges."""
    end = time.monotonic() + limit
    while True:
        late = time.monotonic() > end
        with open(path, encoding="utf-8", errors="replace") as file: text = file.read()
        if late or all(one(text) if callable(one) else one in text for one in said): return text
        time.sleep(0.1)
