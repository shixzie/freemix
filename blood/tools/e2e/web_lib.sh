# Sourced by the web_*.sh scripts from blood/: runs their stories several times in a row.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
export FM_WEB_SERVER="${FM_WEB_SERVER:-probe}" FM_WEB_BROWSER="${FM_WEB_BROWSER:-chromium}"
# A runner and several shows may use the same binaries. Only this story
# owns processes launched with its state or browser profile directory.
story_dir=
web_cleanup() {
    [ -n "$story_dir" ] || return 0
    path=$(python3 -c 'import re,sys; print(re.escape(sys.argv[1]))' "$story_dir/") || return 0
    pkill -KILL -f -- "(--(web-)?state-dir |--user-data-dir=|--profile |--log-target=file:)$path" 2>/dev/null || true
    story_dir=
}
trap web_cleanup EXIT
trap 'exit 1' INT TERM

# The story owns its daemon, browser profiles and optional sound server.
# Stop only those processes, even when the Python driver stops responding.
web_story() {
    story_dir=$FM_WORK
    timeout -k 5 "$@" && story_code=0 || story_code=$?
    web_cleanup
    return "$story_code"
}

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
    unjudged=0
    for story in "$@"; do
        n=1
        whole=1
        while [ "$n" -le "$runs" ]; do
            dir="$FM_WORK/$story-$FM_WEB_SERVER-$FM_WEB_BROWSER-$n"
            mkdir -p "$dir"
            # The first run shows every check, the others only their verdict and what failed.
            story_dir=$dir
            if FM_WORK="$dir" timeout -k 5 400 ${FM_WEB_WRAP:-} python3 -B "tools/e2e/$story.py" >"$dir.out" 2>&1; then
                web_cleanup
                if [ "$n" -eq 1 ]; then cat "$dir.out"; else grep '^PASS\|NOTE' "$dir.out"; fi
            elif [ "$?" -eq 75 ]; then
                # The machine was too busy for a part of it. The other runs may still find a fault, which counts first.
                web_cleanup
                cat "$dir.out"
                unjudged=1 whole=0
            else
                cat "$dir.out"
                tail -5 "$dir"/*.err 2>/dev/null || true
                echo "FAIL $story run $n"
                exit 1
            fi
            n=$((n + 1))
        done
        [ "$whole" -eq 0 ] || echo "PASS $story: $runs runs in a row ($FM_WEB_SERVER, $FM_WEB_BROWSER)"
    done
    [ "$unjudged" -eq 0 ] || exit 75
}
