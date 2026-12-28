#!/bin/sh
# Programs that others wrote for vMix, against the vMix listeners of the real freemixd:
#  1. vmix_http_poller.py, an HTTP client made from vMix's public pages by someone who never saw FreeMix;
#  2. node-vmix, a published TCP library (MIT, https://github.com/jensstigaard/node-vmix), from tools/ci/peers.sh;
#  3. every example script of vMix's own help, from its published text:
#     https://www.vmix.com/help29/WebScripting.html and https://www.vmix.com/help29/VBNetScripting.html
# Bitfocus has no vMix library apart from Companion's module, which vmix_compat.sh and vmix_daemon.sh run.
# The help pages are StudioCoast's and stay out of this tree: tools/ci/peers.sh fetches them (vmix-pages), and a page that is not the
# one we know fails. The VB scripts are compiled by Microsoft's .NET SDK (dotnet), with vmix_script_shim.vb in the
# place of vMix's own objects.
# Needs freemixd and freemix-cli in $FM_BIN. FM_VMIX_RUNS: runs in a row, three by default.
# What a missing peer leaves is judged, the poller always, and then the end is 77.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
. tools/e2e/vmix_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || fail "$name is not built"; done
need_tools python3
R="$FM_WORK/ref"
mkdir -p "$R/pages" "$R/dotnet" "$FM_WORK/home"
export HOME="$FM_WORK/home"
library="" examples=""
if has_peer node-vmix node_modules/node-vmix && has_peer node node.tar.xz; then
    library=1
    need_tools xz
    use_node
    cp -R "$FM_PEERS/node-vmix" "$R/library"
    cp tools/e2e/vmix_library.cjs "$R/library/run.cjs"
    grep -q '"version": "1.7.1"' "$R/library/node_modules/node-vmix/package.json" || fail "node-vmix is not the version we know"
fi
if has_peer vmix-pages VBNetScripting.html && has_peer dotnet sdk.tar.gz; then
    examples=1
    for page in WebScripting VBNetScripting; do peer_file vmix-pages $page.html; cp "$PEER_FILE" "$R/pages/"; done
    peer_file dotnet sdk.tar.gz
    tar -xzf "$PEER_FILE" -C "$R/dotnet"
    export DOTNET_ROOT="$R/dotnet" DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1
fi
echo "clients: the poller${library:+, node-vmix 1.7.1 under Node $(node -v)}${examples:+, Visual Basic of .NET SDK $("$R/dotnet/dotnet" --version)}"
python3 -I tools/e2e/vmix_clients.py "$R" "${FM_VMIX_RUNS:-3}"
want_peer node-vmix node_modules/node-vmix; want_peer node node.tar.xz; want_peer vmix-pages VBNetScripting.html; want_peer dotnet sdk.tar.gz
