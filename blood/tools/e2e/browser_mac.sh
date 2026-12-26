#!/bin/sh
# Live web pages (IN-013) with WebKit on a Mac, in the session of the user who is logged in. UNPROVEN: nobody has run it yet.
#   FM_BIN=/DIR/WITH/freemixd,freemix-cli,freemix-capture-node sh tools/e2e/browser_mac.sh
# Needs python3 and ffmpeg. It takes about four minutes and ends everything it starts.
set -eu
[ "$(uname -s)" = Darwin ] || { echo "NEEDS a Mac"; exit 77; }
: "${FM_BIN:?set FM_BIN to the directory of built executables}"
for tool in python3 ffmpeg ffprobe; do command -v "$tool" >/dev/null || { echo "NEEDS $tool"; exit 77; }; done
for name in freemixd freemix-cli freemix-capture-node; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
ROOM=$(cd "$(mktemp -d "${TMPDIR:-/tmp}/fmmac.XXXXXX")" && pwd -P)
trap 'rm -rf "$ROOM"' EXIT
trap 'exit 130' INT TERM
mkdir "$ROOM/bin" "$ROOM/s" "$ROOM/work"
cp "$FM_BIN/freemixd" "$FM_BIN/freemix-cli" "$ROOM/bin/"
# The Mac's helper is the capture node. The checks know the helper by the name that it has on Linux.
cp "$FM_BIN/freemix-capture-node" "$ROOM/bin/freemix-browser"
chmod 755 "$ROOM/bin/"*
sw_vers
env FM_BIN="$ROOM/bin" FM_WORK="$ROOM/work" XDG_STATE_HOME="$ROOM/s" python3 -P tools/e2e/browser_mac.py
