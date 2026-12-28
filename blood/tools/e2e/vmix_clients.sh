#!/bin/sh
# Programs that others wrote for vMix, against the vMix listeners of the real freemixd:
#  1. vmix_http_poller.py, an HTTP client made from vMix's public pages by someone who never saw FreeMix;
#  2. node-vmix, a published TCP library (MIT, https://github.com/jensstigaard/node-vmix), from tools/ci/peers.sh;
#  3. every example script of vMix's own help, from its published text:
#     https://www.vmix.com/help29/WebScripting.html and https://www.vmix.com/help29/VBNetScripting.html
# Bitfocus has no vMix library apart from Companion's module, which vmix_compat.sh and vmix_daemon.sh run.
# The help pages are StudioCoast's and stay out of this tree: they are fetched, and a page that is not the
# one we know fails. The VB scripts are compiled by Microsoft's .NET SDK, with vmix_script_shim.vb in the
# place of vMix's own objects.
# Needs freemixd and freemix-cli in $FM_BIN, and the network. FM_VMIX_RUNS: runs in a row, three by default.
# Without node-vmix the others are judged, and the end is 77.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
. tools/e2e/vmix_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || fail "$name is not built"; done
install_tools python3 curl xz
R="$FM_WORK/ref"
mkdir -p "$R/pages" "$R/dotnet" "$FM_WORK/home"
library=""
if has_peer node-vmix node_modules/node-vmix; then
    library=1
    cp -R "$FM_PEERS/node-vmix" "$R/library"
fi
export HOME="$FM_WORK/home"
page() { # page NAME SHA256
    curl -fsSL -m 60 "https://www.vmix.com/help29/$1.html" -o "$R/pages/$1.html" || fail "fetching vMix's page $1"
    echo "$2  $R/pages/$1.html" | sha256sum -c - >/dev/null 2>&1 || fail "vMix's page $1 is not the one we know"
}
page WebScripting 07c46044fc2c58364c27cdf74f4927dde27c7203e8e5647551b243079a0d0cea
page VBNetScripting 71fc8824174521cfc1fa93e9f8657738cca0747f0a56d939c42efe98de1f2df6
if [ -n "$library" ]; then
    install_node
    cp tools/e2e/vmix_library.cjs "$R/library/run.cjs"
    grep -q '"version": "1.7.1"' "$R/library/node_modules/node-vmix/package.json" || fail "node-vmix is not the version we know"
fi
SDK=10.0.405
# From Microsoft's own list of this release, releases.json.
case "$NODE_CPU" in
    x64) SDK_SHA=04194d97c08e371b9a91fa0617ad23dc6b228d3f7c776201c01af1433d569f95f3f30c88c6617c3bbc70f54eb8b4c4333a8b02bdb3ec80fb684dce54e2a37da5 ;;
    arm64) SDK_SHA=edd11c67120c01ca567547f5eaf018fbff6dad7f3bf09b2528b81f4e52c99aec931be3a486552578b988937ef3fabf7a097e9d9fdc91473c79503ae3cee8d7bb ;;
esac
curl -fsSL -m 600 "https://builds.dotnet.microsoft.com/dotnet/Sdk/$SDK/dotnet-sdk-$SDK-linux-$NODE_CPU.tar.gz" -o "$R/sdk.tgz" || fail "fetching the .NET SDK"
echo "$SDK_SHA  $R/sdk.tgz" | sha512sum -c - >/dev/null 2>&1 || fail "the .NET SDK is not the file we know"
tar -xzf "$R/sdk.tgz" -C "$R/dotnet"
rm "$R/sdk.tgz"
export DOTNET_ROOT="$R/dotnet" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1
echo "clients: ${library:+node-vmix 1.7.1 under Node $(node -v), }Visual Basic of .NET SDK $("$R/dotnet/dotnet" --version)"
python3 -I tools/e2e/vmix_clients.py "$R" "${FM_VMIX_RUNS:-3}"
[ -n "$library" ] || want_peer node-vmix node_modules/node-vmix
