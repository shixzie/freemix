#!/bin/sh
# Holds FreeMix's HUI against the HUI of another project (swift-midi-controlsurfaces,
# MIT). It builds only on a Mac with Swift 6, and fetches two packages at fixed
# commits. Both transcripts are read from surface_hui_tests.blood, where the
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
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
cp -R "$here/hui_reference/." "$work/"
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
