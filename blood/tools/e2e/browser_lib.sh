# Sourced by the browser_*.sh scripts from blood/: a room for an ordinary user, because Chromium refuses to give
# root a sandbox. Needs root, freemixd, freemix-cli and freemix-browser in $FM_BIN, chromium, ffmpeg and python3.
# The executables must be optimised (`blood build` without --dev): otherwise the daemon cannot blend a clear 1080p
# page and record it at 30 pictures a second.
set -eu
SOURCE=$PWD
: "${FM_BIN:?set FM_BIN to the directory of built executables}"
: "${FM_WORK:?set FM_WORK to an empty scratch directory}"
add_packages() { # PACKAGES...
    missing=""
    for p in "$@"; do dpkg-query -W -f='${Status}' "$p" 2>/dev/null | grep -q 'ok installed' || missing="$missing $p"; done
    [ -n "$missing" ] || return 0
    export DEBIAN_FRONTEND=noninteractive
    apt-get -o DPkg::Lock::Timeout=180 update -qq >"$FM_WORK/apt.log" 2>&1 || true
    # shellcheck disable=SC2086
    apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends $missing >>"$FM_WORK/apt.log" 2>&1 ||
        { tail -n 5 "$FM_WORK/apt.log"; echo "FAIL these packages could not be installed:$missing"; exit 1; }
}
for tool in chromium ffmpeg python3; do command -v "$tool" >/dev/null 2>&1 || add_packages "$tool"; done
for tool in chromium ffmpeg python3 setpriv getent; do command -v "$tool" >/dev/null || { echo "FAIL this script needs $tool"; exit 1; }; done
for name in freemixd freemix-cli freemix-browser; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
USER_NAME=fmbrowser
id "$USER_NAME" >/dev/null 2>&1 || useradd -m "$USER_NAME"
ROOM="$(mktemp -d /tmp/fmbrowser.XXXXXX)"
cleanup() {
    code=$?
    trap - EXIT INT TERM
    pkill -KILL -u "$USER_NAME" 2>/dev/null || true
    # A failed run keeps its logs where the caller looks.
    [ "$code" -eq 0 ] || cp "$ROOM"/work/*.log "$FM_WORK"/ 2>/dev/null || true
    rm -rf "$ROOM"
    exit "$code"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
mkdir "$ROOM/bin" "$ROOM/work" "$ROOM/tools" "$ROOM/s"
cp "$FM_BIN/freemixd" "$FM_BIN/freemix-cli" "$ROOM/bin/"
# Another helper, to see that a check fails on it.
cp "$FM_BIN/${BROWSER_HELPER:-freemix-browser}" "$ROOM/bin/freemix-browser"
cp tools/e2e/browser_*.py "$ROOM/tools/"
chmod 755 "$ROOM" "$ROOM/bin" "$ROOM/bin/"*
chown -R root:root "$ROOM/bin"
chown -R "$USER_NAME" "$ROOM/work" "$ROOM/s"
cd "$ROOM"
in_room() { # SCRIPT.py: as the ordinary user, with a state folder whose path is short enough for sockets
    setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --clear-groups env HOME="$ROOM/work" XDG_STATE_HOME="$ROOM/s" FM_BIN="$ROOM/bin" FM_WORK="$ROOM/work" \
        BROWSER_CASES="${BROWSER_CASES:-}" python3 -P "$ROOM/tools/$1"
}
