#!/bin/sh
# Holds FreeMix's HUI against the HUI of another project (swift-midi-controlsurfaces,
# MIT). It builds only on a Mac with Swift 6, from two packages at fixed commits that
# tools/ci/peers.sh fetches (hui). Both transcripts are read from surface_hui_tests.blood, where the
# tests say that FreeMix takes the first and sends the second.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
tests="$here/../../pkgs/automation/surface_hui_tests.blood"
fail() { echo "hui_reference: FAIL: $*" >&2; exit 1; }
[ "$(uname)" = Darwin ] || fail "needs a Mac"
command -v swift >/dev/null || fail "needs Swift 6"
part() { sed -n "s/^priv const $1: str = \"\\(.*\\)\"\$/\\1/p" "$tests"; }
from=$(part HUI_FROM_SURFACE); to=$(part HUI_TO_SURFACE)
[ -n "$from" ] && [ -n "$to" ] || fail "no transcripts in $tests"
cd "$here/../.."
. tools/e2e/present.sh
peer_file hui swift-midi-controlsurfaces.tgz; surfaces=$PEER_FILE
peer_file hui swift-midi-core.tgz; core=$PEER_FILE
work=${FM_WORK:-$FM_PEERS/hui/build}; rm -rf "$work/hui"; work="$work/hui"; mkdir -p "$work"; trap 'rm -rf "$work"' EXIT
cp -R tools/e2e/hui_reference/. "$work/"
for name in swift-midi-controlsurfaces swift-midi-core; do mkdir "$work/$name"; done
tar -xzf "$surfaces" -C "$work/swift-midi-controlsurfaces" --strip-components=1
tar -xzf "$core" -C "$work/swift-midi-core" --strip-components=1
# What they would fetch themselves: each other, and a package for tests that are not built here.
sed 's|\.package(url: "[^"]*/swift-midi-core", from: "[^"]*")|.package(path: "../swift-midi-core")|' "$work/swift-midi-controlsurfaces/Package.swift" >"$work/new" && mv "$work/new" "$work/swift-midi-controlsurfaces/Package.swift"
sed -e '/swift-testing-extensions/d' "$work/swift-midi-core/Package.swift" >"$work/new" && mv "$work/new" "$work/swift-midi-core/Package.swift"
! grep -n "url:" "$work"/*/Package.swift || fail "a package would still be fetched"
swift build --package-path "$work" >"$work/build.log" 2>&1 || { tail -20 "$work/build.log" >&2; fail "build"; }
tool="$work/.build/debug/hui-reference"

said=$("$tool" surface | tr '\n' '|'); said=${said%|}
[ "$said" = "$from" ] || fail "the surface sends something else:
$said
$from"
echo "PASS what the surface sends, $(echo "$from" | tr '|' '\n' | wc -l | tr -d ' ') actions"

shown=$("$tool" host "$to")
expect() { echo "$shown" | grep -qF "$1" || fail "expected '$1' in:
$shown"; }
expect "reply 90 00 7F"
expect "strip 1 name [Ca12] fader 0 mute false select false rec true lights [*********  ] meter 9 9"
expect "strip 2 name [In 2] fader 16383 mute true select true rec false lights [        *  ] meter 0 0"
expect "time [21.43.05.17] timecode light true"
expect "top [Ca12 In 2 "
expect "zone 4 [-60  MUTE ]"
expect "play false record true punch-in false"
echo "PASS what the surface shows"
