# Sourced by the web_*.sh scripts from blood/: runs their stories several times in a row.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
export FM_WEB_SERVER="${FM_WEB_SERVER:-probe}" FM_WEB_BROWSER="${FM_WEB_BROWSER:-chromium}"
trap 'pkill -KILL -f "$FM_BIN/freemix(d|-web-probe)" 2>/dev/null || true; pkill -KILL -f "$FM_WORK/.*\.profile" 2>/dev/null || true' EXIT
trap 'exit 1' INT TERM

# web_install PROGRAM PACKAGE...: only what the machine lacks.
web_install() {
    program=$1; shift
    command -v "$program" >/dev/null 2>&1 && return 0
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "$@"; } >"$FM_WORK/apt.log" 2>&1 ||
        { tail -5 "$FM_WORK/apt.log"; echo "FAIL cannot install $*"; exit 1; }
}

# web_runs RUNS STORY...: every story RUNS times in a row.
web_runs() {
    runs=$1; shift
    for tool in python3; do command -v "$tool" >/dev/null || { echo "FAIL $tool is missing"; exit 1; }; done
    [ "$FM_WEB_BROWSER" != chromium ] || web_install chromium chromium
    # Ubuntu's Chromium is a snap with a /tmp of its own: this script would never see its profile there.
    if [ "$FM_WEB_BROWSER" = chromium ] && [ "$(readlink -f "$(command -v chromium)")" = /usr/bin/snap ]; then
        case "$FM_WORK/" in "$HOME"/[!.]*) ;; *) echo "NEEDS FM_WORK in a folder of $HOME, or a Chromium that is no snap"; exit 77 ;; esac
    fi
    needs="freemix-web-probe"
    [ "$FM_WEB_SERVER" = probe ] || needs="$needs freemixd freemix-cli"
    [ "$FM_WEB_SERVER" != daemon-tls ] || web_install certutil libnss3-tools
    for one in $needs; do [ -x "$FM_BIN/$one" ] || { echo "FAIL $one is not built"; exit 1; }; done
    for story in "$@"; do
        n=1
        while [ "$n" -le "$runs" ]; do
            dir="$FM_WORK/$story-$FM_WEB_SERVER-$FM_WEB_BROWSER-$n"
            mkdir -p "$dir"
            # The first run shows every check, the others only their verdict and what failed.
            if FM_WORK="$dir" timeout 400 ${FM_WEB_WRAP:-} python3 -B "tools/e2e/$story.py" >"$dir.out" 2>&1; then
                if [ "$n" -eq 1 ]; then cat "$dir.out"; else grep '^PASS\|NOTE' "$dir.out"; fi
            else
                cat "$dir.out"
                tail -5 "$dir"/*.err 2>/dev/null || true
                echo "FAIL $story run $n"
                exit 1
            fi
            n=$((n + 1))
        done
        echo "PASS $story: $runs runs in a row ($FM_WEB_SERVER, $FM_WEB_BROWSER)"
    done
}
