#!/bin/sh
# Inside the container: puts one more Blood release next to those that are there. The default stays.   toolchain.sh VERSION SHA256
#   A job takes it with `blood=VERSION` (FM_BLOOD=VERSION in the clients) or because its tree pins it (`toolchain:` in workspace.blood).
# Only for machines of an older image; the next image has the release in its Dockerfile.
set -eu
version=$1 sum=$2; to=/root/.blood/toolchains/v$version
if [ ! -x "$to/blood" ]; then
    W=$(mktemp -d /root/.blood/new.XXXXXX); trap 'rm -rf "$W"' EXIT
    curl -fsSL --proto =https --retry 5 -o "$W/blood.tgz" "https://github.com/anomalyco/blood/releases/download/v$version/blood-$version-linux-x86_64.tar.gz"
    echo "$sum  $W/blood.tgz" | sha256sum -c --quiet -
    mkdir "$W/v"; tar xzf "$W/blood.tgz" --no-same-owner -C "$W/v"; chmod 755 "$W/v"; mv "$W/v" "$to"
fi
[ "$("$to/blood" --version | cut -d' ' -f2)" = "$version" ] || { echo "toolchain.sh: $to is not Blood $version" >&2; exit 1; }
echo "BLOOD $(ls /root/.blood/toolchains | tr '\n' ' ')default $(cd / && /root/.blood/bin/blood --version | cut -d' ' -f2)"
