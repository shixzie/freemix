# Shared by the end-to-end scripts, which source it from blood/.
# FM_BIN holds the built executables; FM_WORK is an empty scratch directory.
# Secrets live only in the environment and in curl's stdin, never in argv or output.
set -eu
: "${FM_BIN:?set FM_BIN to the directory of built executables}"
: "${FM_WORK:?set FM_WORK to an empty scratch directory}"
umask 077

BUNDLE="$FM_WORK/show.freemix"
LOG="$FM_WORK/daemon.log"
DAEMON=""
GUARD=""

pass() { echo "PASS $1"; }

fail() {
    FAILED=1
    echo "FAIL $1" >&2
    if [ -s "$LOG" ]; then
        echo "--- end of the daemon log" >&2
        tail -n 30 "$LOG" >&2
    fi
    exit 1
}

need() {
    for tool in "$@"; do command -v "$tool" >/dev/null 2>&1 || fail "this script needs $tool"; done
}

# lacks WHAT: this machine cannot run the script. run_all.sh counts that as skipped, not as failed.
lacks() { echo "NEEDS $1"; exit 77; }
. tools/e2e/present.sh
need_x86() { [ "$(uname -m)" = x86_64 ] || lacks "x86-64: $1"; }
# need_ffmpeg PROTOCOL...: what the installed FFmpeg was built with.
need_ffmpeg() {
    for protocol in "$@"; do
        ffmpeg -hide_banner -protocols 2>/dev/null | grep -qw "$protocol" || lacks "an FFmpeg with $protocol; $(command -v ffmpeg) has none"
    done
}

need_binary() {
    [ -x "$FM_BIN/$1" ] || fail "$FM_BIN/$1 is missing; build it in this slot first"
}

cleanup() {
    code=$?
    trap - EXIT INT TERM
    if [ -n "$GUARD" ]; then kill "$GUARD" 2>/dev/null || true; fi
    if [ -n "$DAEMON" ]; then
        kill -KILL "$DAEMON" 2>/dev/null || true
        wait "$DAEMON" 2>/dev/null || true
    fi
    end_own "$FM_WORK" freemixd ffmpeg
    give_back
    exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Two different ports that were free a moment ago. They lie below the range from
# which the kernel takes the ports of outgoing connections, so none of those can
# take one before the daemon does.
pick_ports() {
    set -- $(python3 -c '
import random, socket
held = []
while len(held) < 2:
    s = socket.socket()
    try: s.bind(("127.0.0.1", random.randrange(20000, 30000)))
    except OSError: continue
    held.append(s)
print(*[s.getsockname()[1] for s in held])')
    HTTP_PORT=$1
    CONTROL_PORT=$2
    CONTROL="127.0.0.1:$CONTROL_PORT"
}

random_token() { python3 -c 'import secrets; print(secrets.token_hex(32))'; }

make_tokens() {
    OPERATOR=$(random_token)
    VIEWER=$(random_token)
    ADMIN=$(random_token)
}

# api TOKEN METHOD PATH [JSON]: the body goes to $FM_WORK/body, the status to stdout.
api() {
    {
        printf 'header = "Authorization: Bearer %s"\n' "$1"
        printf 'request = "%s"\n' "$2"
        printf 'url = "http://127.0.0.1:%s%s"\n' "$HTTP_PORT" "$3"
        if [ $# -gt 3 ]; then
            printf 'header = "Content-Type: application/json"\n'
            printf 'data = "%s"\n' "$(printf '%s' "$4" | sed 's/\\/\\\\/g; s/"/\\"/g')"
        fi
    } | curl -sS -m 10 -o "$FM_WORK/body" -w '%{http_code}' -K - 2>"$FM_WORK/curl.err" || true
}

start_daemon() {
    # An Admin token keeps paired devices below HOME; --web-state-dir needs --web-listen.
    mkdir -p "$FM_WORK/home"
    HOME="$FM_WORK/home" FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" FREEMIX_ADMIN_TOKEN="$ADMIN" \
        "$FM_BIN/freemixd" serve "$BUNDLE" --sim --port "$HTTP_PORT" --control-listen "$CONTROL" "$@" >>"$LOG" 2>&1 &
    DAEMON=$!
    tries=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        # A zombie still answers `kill -0`, so ask the process table.
        case "$(ps -o stat= -p "$DAEMON" 2>/dev/null || true)" in
            ''|Z*) fail "the daemon ended before it was ready" ;;
        esac
        tries=$((tries + 1))
        [ "$tries" -lt 300 ] || fail "the daemon was not ready within 60 seconds"
        sleep 0.2
    done
}

# logged WORDS: whether the daemon says them. It writes its log through a queue, a moment after what a line tells of, so this waits up to 20 s.
logged() {
    looks=0
    until grep -qF -- "$1" "$LOG"; do looks=$((looks + 1)); [ "$looks" -lt 100 ] || return 1; sleep 0.2; done
}

# film PATH: that path again, a file that freemixd recorded. Fails with the reason if the recording went on in another file. After its end.
film() { python3 -B tools/e2e/program_film.py "$1"; }

# stop_daemon SIGNAL: leaves the exit code in STOPPED. A hung daemon is killed and reads as 137.
stop_daemon() {
    kill "-$1" "$DAEMON" || fail "the daemon was already gone"
    # Short sleeps: the one that outlives the guard is gone within a second.
    ( n=0; while [ "$n" -lt 60 ]; do sleep 1; n=$((n + 1)); done; kill -KILL "$DAEMON" 2>/dev/null ) >/dev/null 2>&1 &
    GUARD=$!
    STOPPED=0
    wait "$DAEMON" || STOPPED=$?
    DAEMON=""
    kill "$GUARD" 2>/dev/null || true
    wait "$GUARD" 2>/dev/null || true
    GUARD=""
}

# check NAME FILE EXPRESSION: EXPRESSION is Python over `d`, the decoded JSON file.
check() {
    python3 - "$2" "$3" <<'PY' || fail "$1"
import json, sys
text = open(sys.argv[1], encoding="utf-8").read()
try:
    d = json.loads(text)
    good = bool(eval(sys.argv[2], {"d": d}))
except Exception as error:
    print("  %s: %s" % (type(error).__name__, error), file=sys.stderr)
    good = False
if not good:
    print("  expected %s\n  got %s" % (sys.argv[2], text[:1500]), file=sys.stderr)
    sys.exit(1)
PY
    pass "$1"
}

# field FILE EXPRESSION: prints one value of a JSON file.
field() { python3 -c 'import json,sys; print(eval(sys.argv[2], {"d": json.load(open(sys.argv[1], encoding="utf-8"))}))' "$1" "$2"; }

# No secret may reach a log or an answer kept in the scratch directory.
no_secrets() {
    for secret in "$OPERATOR" "$VIEWER" "$ADMIN"; do
        # The pattern comes from stdin so that it is not in argv.
        if printf '%s\n' "$secret" | grep -rqF -f - "$FM_WORK"; then fail "a token was written to disk"; fi
    done
    pass "$1"
}
