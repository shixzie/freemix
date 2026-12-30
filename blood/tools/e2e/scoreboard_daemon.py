"""See scoreboard_daemon.sh."""
import atexit, json, os, signal, subprocess, sys, time
import web_daemon
from web_cdp import BIN, WORK, Failed

ROUNDS = max(5, int(os.environ.get("FM_PRESSES", "200")) // 20)     # rows of the file; at least twenty presses go with each
WRONG = os.environ.get("FM_BOARD_WRONG", "")    # a red run on purpose: "count" makes a press that is not told, "hold" resumes too early
DESK, FILE = WORK + "/desk", WORK + "/desk/score.csv"
HOME, HOME_SCORE, AWAY, AWAY_SCORE = "1", "2", "3", "4"         # the fields of the score bug
FREE, FED = 1, 2                                # shortcuts: one point for Away score, which has no feed, and one for Home score


def check(what, good, more=""):
    print(("PASS " if good else "FAIL ") + what + ("" if good else " | " + str(more)[:1500]), flush=True)
    if not good:
        sys.exit(1)


class Board(web_daemon.Daemon):
    sent, again, late, child = 0, 0, 0, None

    def start(self):
        held.append(self)
        super().start()

    def make_title(self):
        pass

    def call(self, method, values, *more):
        """One `freemix-cli agent call`: whether it went well, and its JSON."""
        r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(values), "--control", "127.0.0.1:%d" % self.control, *more],
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60, env=self.env(FREEMIX_CONTROL_TOKEN=self.keys["admin"]))
        text = r.stdout if r.returncode == 0 else r.stdout + r.stderr
        try:
            return r.returncode == 0, json.loads(text[text.index("{"):text.rindex("}") + 1])
        except ValueError:
            raise Failed("%s: %r" % (method, text[-800:]))

    def edit(self, method, values, grant, key):
        """One change under one retry key. Without an answer the same key goes out again, so it cannot count twice."""
        why = None
        for _ in range(40):
            good, now = self.call("show.get", {})
            if not good:
                time.sleep(0.1)
                continue
            whole = dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey=key)
            good, got = self.call(method, whole, "--project", now["project"], "--grant", grant)
            if good:
                return whole, got
            why = got.get("error", got)
            if why.get("code") == "revision_conflict":  # the feed wrote a row in between; nothing was done
                Board.late += 1
            elif why.get("unknown") or why.get("retryable"):
                Board.again += 1
            else:
                break
            time.sleep(0.05)
        raise Failed("%s %s: %r" % (method, key, why))

    def run_shortcut(self, shortcut, key, revision):
        """The command line as an administrator, who may write into titles."""
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, "shortcut", "run", str(shortcut), "--as-admin", "--key", key,
                            "--expect-revision", revision, "--json"], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60, env=self.env(FREEMIX_CONTROL_TOKEN=self.keys["admin"]))
        return r.returncode, json.loads(r.stdout)["revision"] if r.returncode == 0 else r.stderr

    def press(self, shortcut, twice=False):
        """One press under one key. Without an answer the same press goes out again, so it cannot count twice."""
        Board.sent += 1
        key, end = "press-%d" % Board.sent, time.monotonic() + 30
        while True:
            good, now = self.call("show.get", {})
            code, got = self.run_shortcut(shortcut, key, now["revision"]) if good else (3, now)
            if code == 0:
                break
            if "the show changed first" in str(got):    # the feed wrote a row in between; nothing was done
                Board.late += 1
            elif code == 3:
                Board.again += 1
            else:
                raise Failed("%s: exit %d, %s" % (key, code, got))
            if time.monotonic() > end:
                raise Failed("%s: no luck in 30 s, exit %d, %s" % (key, code, got))
        if twice:
            code, second = self.run_shortcut(shortcut, key, now["revision"])
            check("%s sent a second time is answered as the same press" % key, code == 0 and second == got, (got, code, second))

    def fields(self):
        """{field: value} of the title."""
        end = time.monotonic() + 30
        while True:
            good, got = self.call("titles.get", {"title": str(self.title)}, "--grant", "graphics-read")
            if good:
                self.revision = got["titleRevision"]
                return {str(f["field"]): str(f.get(f["kind"])) for f in got["fields"]}
            if time.monotonic() > end:
                raise Failed("titles.get: %r" % got)
            time.sleep(0.1)

    def score(self):
        now = self.fields()
        return now[HOME], int(now[HOME_SCORE]), now[AWAY], int(now[AWAY_SCORE])

    def shows(self, want, what):
        end = time.monotonic() + 30
        while (now := self.score()) != want and time.monotonic() < end:
            time.sleep(0.1)
        check(what, now == want, "%r, not %r; %s" % (now, want, self.feeds()))

    def remote(self, *words, key="admin", ok=True):
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *words], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60,
                           env=self.env(FREEMIX_CONTROL_TOKEN=self.keys[key]))
        if ok and r.returncode:
            raise Failed("remote %s: %s%s" % (" ".join(words), r.stdout[-400:], r.stderr[-400:]))
        return r.stdout + r.stderr if ok else (r.returncode, r.stdout + r.stderr)

    def refused(self, what, why, revision, key="admin"):
        """Refused for this reason. Any other failure says nothing, so it is asked again."""
        end = time.monotonic() + 30
        while True:
            code, said = self.remote("feed", "resume", "board", revision, key=key, ok=False)
            if code == 0 or why in said or time.monotonic() > end:
                break
            time.sleep(0.2)
        check("%s is refused: %s" % (what, why), code != 0 and why in said, (code, said))

    def feeds(self):
        return self.remote("feeds", "--details")    # without it the answer does not say how to go on

    def feed_is(self, word):
        """Waits until `feeds` says so."""
        said, end = lambda text: ("source=score " + word) in " ".join(text.split()), time.monotonic() + 30
        while not said(text := self.feeds()) and time.monotonic() < end:
            time.sleep(0.1)
        check("`feeds` says %s" % word, said(text), text)
        return text

    def has_read(self, number):
        """Until the daemon itself has the row in hand: a preview shows it and sends nothing to the title."""
        end = time.monotonic() + 30
        while str(number) not in (text := self.remote("feed", "preview", "board")).replace('"', " ").split() and "=%d" % number not in text:
            if time.monotonic() > end:
                check("the daemon has read the row with %d" % number, False, text)
            time.sleep(0.1)


def put(home, points, away):
    """Replaces the file whole, as a scoring program should."""
    with open(DESK + "/.new", "w") as f:
        f.write("home,points,away\n%s,%d,%s\n" % (home, points, away))
    os.rename(DESK + "/.new", FILE)


def run():
    # A first run makes the title; the shortcuts are then put into the project, because the command line writes only text into a title.
    os.makedirs(DESK)
    os.makedirs(os.environ["XDG_STATE_HOME"], mode=0o700, exist_ok=True)
    board = Board("board", media=("--native-media",))
    board.agent("designs.create", {"title": str(board.title), "name": "Score", "preset": "score_bug", "width": 1920, "height": 1080}, "edit")
    board.stop()
    path = board.bundle + "/project.json"
    with open(path) as f:
        whole = json.load(f)
    step = lambda field: {"TitleNumber": {"input": {"Fixed": {"input": {"value": board.title}}}, "field": int(field), "update": {"Delta": {"delta": 1}}}}
    whole["project"]["shortcuts"] = [{"id": n, "name": name, "enabled": True, "key": None, "osc": None, "action": {"Actions": {"actions": [step(field)]}}}
                                     for n, name, field in ((FREE, "Point for Away", AWAY_SCORE), (FED, "Point for Home", HOME_SCORE))]
    with open(path, "w") as f:
        json.dump(whole, f)
    put("Hawks", 1000, "Owls")
    launch = WORK + "/feeds.json"
    with open(launch, "w") as f:
        json.dump({"version": 1, "sources": [{"id": "score", "file": {"root": DESK, "path": "score.csv"}, "format": "csv", "interval_ms": 1000, "stale_ms": 60000}],
                   "titles": [{"id": "board", "source": "score", "input": board.title, "row": 0, "fields": [
                       {"field": int(HOME), "column": "home", "kind": "text"}, {"field": int(HOME_SCORE), "column": "points", "kind": "number"},
                       {"field": int(AWAY), "column": "away", "kind": "text"}]}]}, f)
    os.chmod(launch, 0o600)
    board.media = ["--native-media", "--data-feeds", launch]
    board.link = None
    board.start()
    board.shows(("Hawks", 1000, "Owls", 0), "the row of the file is on the title")
    board.edit("titles.take", {"title": str(board.title), "titleRevision": board.revision, "channel": 1}, "switch", "take-1")

    # ---- presses on the free score. After every new row they go on until it is on the title, so rows land among them at any speed.
    n, twice, slowest, began = 0, 0, 0.0, time.monotonic()
    for row in range(1, ROUNDS + 1):
        put("Hawks", 1000 + row, "Owls")
        written = time.monotonic()
        least, end, landed = n + 20, time.monotonic() + 60, False
        while n < least or not landed:
            if time.monotonic() > end:
                check("row %d comes onto the title while the presses go on" % row, False, (board.score(), board.feeds()))
            n += 1
            again = n % 40 == 0
            board.press(FREE, twice=again)
            twice += again
            if n % 5 == 0:
                now = board.score()
                if now[3] != n:
                    check("%d presses count %d" % (n, n), False, now)
                if now[1] == 1000 + row and not landed:
                    landed, slowest = True, max(slowest, time.monotonic() - written)
        check("row %d came onto the title among the presses, and %d presses count %d" % (row, n, n), True)
    # An agent presses too. The shortcut writes into a title, so it says so and has both grants.
    board.edit("shortcuts.run", {"shortcut": str(FREE), "needsEdit": True}, "automation,edit", "agent-press-1")
    n += 1
    if WRONG == "count":
        board.press(FREE)
    last = 1000 + ROUNDS
    board.shows(("Hawks", last, "Owls", n), "%d presses count %d beside the last row of the file" % (n, n))
    print("  info %d presses in %.0f s; %d sent again without an answer, %d met a new row first, %d sent twice on purpose; %d rows of the feed in between, seen on the title at most %.1f s after they were written (looked at every five presses)"
          % (Board.sent, time.monotonic() - began, Board.again, Board.late, twice, ROUNDS, slowest), flush=True)
    board.feed_is("current")

    # ---- after a press on the fed score the feed holds its next row back
    count = n
    board.press(FED)
    board.shows(("Hawks", last + 1, "Owls", count), "a press on the fed score counts too")
    put("Eagles", 2000, "Crows")    # the feed looks at the title when it has something to write
    text = board.feed_is("conflict")
    check("it says that a mapped field was edited and how to go on", "a mapped field was edited" in text and "feed resume board revision:" in text, text)
    if WRONG == "hold":
        board.fields()
        board.remote("feed", "resume", "board", "revision:" + board.revision)
    for row in (2000, 2001):
        if row > 2000:
            put("Eagles", row, "Crows")
        board.has_read(row)
        board.press(FREE)
        count += 1
        check("the row with %d is read and does not overwrite the title; the free score counts on" % row, board.score() == ("Hawks", last + 1, "Owls", count), board.score())

    # ---- a restart, with a row that is newer still
    board.stop()
    check("the daemon ends cleanly", board.child.returncode == 0, board.child.returncode)
    put("Eagles", 2002, "Crows")
    board.link = None
    board.start()
    board.feed_is("conflict")
    board.has_read(2002)
    board.press(FREE)
    count += 1
    check("after a restart the counts are there, the feed is still held and the free score counts on", board.score() == ("Hawks", last + 1, "Owls", count), board.score())

    # ---- resume
    board.refused("a resume for an older title", "the title has changed since that revision", "revision:%d" % (int(board.revision) - 1))
    board.refused("a resume with an operator's token", "this command needs graphics access; the token grants only", "revision:" + board.revision, key="operator")
    check("neither moved the title", board.score() == ("Hawks", last + 1, "Owls", count), board.score())
    board.remote("feed", "resume", "board", "revision:" + board.revision)
    board.shows(("Eagles", 2002, "Crows", count), "a resume brings the feed back and leaves the free score")
    board.feed_is("current")
    put("Eagles", 2003, "Crows")
    board.shows(("Eagles", 2003, "Crows", count), "and the next row follows")

    # ---- a crash right after a press
    board.press(FREE)
    count += 1
    board.kill()
    board.link = None
    board.start()
    board.shows(("Eagles", 2003, "Crows", count), "a SIGKILL right after a press loses neither the press nor the row")
    put("Eagles", 2004, "Crows")
    board.shows(("Eagles", 2004, "Crows", count), "and the feed goes on")
    check("every press counted once", count == board.score()[3] and Board.sent == count + 1, (Board.sent, count))
    board.stop()
    check("the last daemon ends cleanly", board.child.returncode == 0, board.child.returncode)


held = []


def leave():
    for d in held:
        if d.child and d.child.poll() is None:
            d.kill()


atexit.register(leave)
for sign in (signal.SIGTERM, signal.SIGINT):
    signal.signal(sign, lambda *_: sys.exit(143))
try:
    run()
except Failed as why:
    print("FAIL %s" % str(why)[:2000], flush=True)
    sys.exit(1)
