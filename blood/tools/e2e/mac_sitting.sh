#!/bin/sh
# The part of a sitting at a Mac that needs no eyes: builds the programs, puts the app together, runs doctor and
# the three smoke scripts with the programs from the app, and tries the launch agent's start script.
#   sh tools/e2e/mac_sitting.sh [IDENTIFIER VERSION BUILD]     from blood/, as yourself and not as root
# Needs blood with the packages of package.lock (`blood pkg fetch` brings them), Xcode's command line tools, FFmpeg with x264, python3 and curl. It writes to $FM_OUT, or to
# dist/mac-sitting, and leaves it. It installs, signs and loads nothing.
#
# WRITTEN WITHOUT A MAC AND NEVER RUN ON ONE: its first run is part of the test. A PASS line below says only what
# that line names. Windows, pictures, sound and the questions of macOS need a person: see the certification list.
set -eu
IDENTIFIER=${1:-org.example.studio}
VERSION=${2:-$(sed -n 's/^pub const RELEASE: str = "\(.*\)"/\1/p' pkgs/install/release.blood)}
BUILD=${3:-1}
stop() { echo "FAIL $1" >&2; exit 1; }
[ "$(uname -s)" = Darwin ] || stop "this script is for macOS; package_linux.sh and systems_smoke.sh are for Linux"
[ "$(id -u)" != 0 ] || stop "run it as yourself, not as root"
[ -n "$VERSION" ] || stop "no version in pkgs/install/release.blood"
for tool in blood xcrun codesign plutil otool ffmpeg ffprobe python3 curl; do command -v "$tool" >/dev/null || stop "this script needs $tool"; done
xcrun --find clang >/dev/null || stop "install Xcode's command line tools: xcode-select --install"
umask 022
out=${FM_OUT:-$PWD/dist/mac-sitting}
mkdir -p "$out/bin"
out=$(cd "$out" && pwd)
echo "everything goes to $out"
sw_vers
uname -m

awk -F'\t' '!/^#/ && $4 == "yes" {print $1, $2}' tools/package/programs.tsv >"$out/programs"
[ -s "$out/programs" ] || stop "programs.tsv names no program for macOS"
while read -r name entry; do
    blood build --db "$out/db" "$entry" -o "$out/bin/$name" </dev/null >"$out/build.log" 2>&1 || { tail -40 "$out/build.log"; stop "$name does not build"; }
    said=$("$out/bin/$name" --version </dev/null | head -1)
    case "$said" in "$name $VERSION"*) ;; *) stop "$name says '$said'" ;; esac
    # A library from Homebrew would be missing on other Macs.
    if otool -L "$out/bin/$name" | tail -n +2 | grep -v '^[[:space:]]*/usr/lib/\|^[[:space:]]*/System/Library/' | grep .; then stop "$name needs a library that other Macs lack"; fi
    echo "PASS built $said"
done <"$out/programs"

python3 -B tools/package/package.py mac
rm -rf "$out/release"
"$out/bin/freemix-verify" studio-bundle --from "$out/bin" --identifier "$IDENTIFIER" --version "$VERSION" --build "$BUILD" --output "$out/release" >"$out/bundle.log" || { cat "$out/bundle.log"; stop "studio-bundle"; }
app="$out/release/FreeMix Studio.app"
python3 -B tools/package/package.py app "$out/bin" "$app"
plutil -lint "$app/Contents/Info.plist" "$app/Contents/Library/LaunchAgents/com.freemix.daemon.plist" tools/package/macos/entitlements/*.plist
for key in NSMicrophoneUsageDescription NSCameraUsageDescription NSScreenCaptureUsageDescription NSLocalNetworkUsageDescription; do
    [ -n "$(plutil -extract "$key" raw -o - "$app/Contents/Info.plist")" ] || stop "Info.plist lacks $key"
done
echo "PASS the app holds every file of macos/layout.tsv, and its lists can be read"

"$app/Contents/MacOS/freemix-cli" doctor --json >"$out/doctor.json" || true
python3 - "$out/doctor.json" <<'P' || stop "doctor finds faults"
import json, sys
d = json.load(open(sys.argv[1]))
for c in d["checks"]: print("  %-8s %-10s %-28s %s" % (c["state"], c["finding"], c["check"], c["detail"]))
sys.exit(0 if d["ok"] and d["checks"] else 1)
P
echo "PASS doctor finds no fault in the app"

for script in daemon_smoke agent_smoke mcp_smoke; do
    rm -rf "$out/$script"
    mkdir "$out/$script"
    if FM_BIN="$app/Contents/MacOS" FM_WORK="$out/$script" sh "tools/e2e/$script.sh" >"$out/$script.log" 2>&1; then echo "PASS $script.sh with the programs of the app"
    else tail -30 "$out/$script.log"; stop "$script.sh"; fi
done

# As the launch agent starts it, with a state folder of its own and simulated media.
state="$out/state folder"
"$app/Contents/Resources/start" "$state" --sim --listen 127.0.0.1:18870 --control-listen 127.0.0.1:18871 >"$out/start.log" 2>&1 &
daemon=$!
trap 'kill -KILL "$daemon" 2>/dev/null || true' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
n=0
while :; do
    key=$(sed -n 's/^FREEMIX_VIEWER_TOKEN=//p' "$state/tokens" 2>/dev/null || true)
    code=$(printf 'header = "Authorization: Bearer %s"\n' "$key" | curl -s -K - -o /dev/null -w '%{http_code}' http://127.0.0.1:18870/api/status || true)
    [ "$code" != 200 ] || break
    n=$((n + 1))
    [ "$n" -lt 100 ] || { tail "$out/start.log"; stop "the daemon does not answer"; }
    sleep 0.2
done
kill -TERM "$daemon"
code=0
wait "$daemon" || code=$?
trap - EXIT INT TERM
[ "$code" = 0 ] || { tail "$out/start.log"; stop "the daemon ends with $code"; }
[ "$(stat -f %Lp "$state/tokens")" = 600 ] || stop "others can read the tokens"
echo "PASS the start script of the launch agent runs the daemon, also from a folder with a space"
echo "PASS mac_sitting. Next, by hand: sign with tools/package/macos/sign.sh \"$app\", then the certification list."
