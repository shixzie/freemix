#!/bin/sh
# Live web pages (IN-013) with the real daemon, helper and Chromium: pictures
# with alpha, clicks and typing through the CLI and an agent, the network
# boundary, and recovery from kills, endless loops and memory hogs.
# Needs root (to become an ordinary user), freemixd, freemix-cli and
# freemix-browser in $FM_BIN, chromium, ffmpeg and python3.
# The executables must be optimised (`blood build` without --dev): otherwise the
# daemon cannot blend a clear 1080p page and record it at 30 pictures a second.
# BROWSER_CASES picks some of browser_input.py's cases.
set -eu
: "${FM_BIN:?set FM_BIN to the directory of built executables}"
: "${FM_WORK:?set FM_WORK to an empty scratch directory}"
for tool in chromium ffmpeg python3 setpriv getent; do command -v "$tool" >/dev/null || { echo "FAIL this script needs $tool"; exit 1; }; done
for name in freemixd freemix-cli freemix-browser; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
# Chromium refuses to give root a sandbox, so everything runs as an ordinary user.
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
mkdir "$ROOM/bin" "$ROOM/work" "$ROOM/tools"
cp "$FM_BIN/freemixd" "$FM_BIN/freemix-cli" "$FM_BIN/freemix-browser" "$ROOM/bin/"
cp tools/e2e/browser_input.py tools/e2e/browser_show.py "$ROOM/tools/"
chmod 755 "$ROOM" "$ROOM/bin" "$ROOM/bin/"*
chown -R root:root "$ROOM/bin"
chown -R "$USER_NAME" "$ROOM/work"
cd "$ROOM"
setpriv --reuid="$USER_NAME" --regid="$USER_NAME" --clear-groups env HOME="$ROOM/work" FM_BIN="$ROOM/bin" FM_WORK="$ROOM/work" \
    BROWSER_CASES="${BROWSER_CASES:-}" python3 -P "$ROOM/tools/browser_input.py"
