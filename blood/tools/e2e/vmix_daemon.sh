#!/bin/sh
# The vMix listeners of the real freemixd, with native media and a recording
# that vMix itself starts and stops: tokens, roles, the state document, 32
# subscribers through 240 cuts, Bitfocus Companion's own vMix module, a restart
# under all of them, and --vmix-tcp-role. Linux only: it reads /proc.
# Needs freemixd and freemix-cli in $FM_BIN. Companion's module and its Node come from tools/ci/peers.sh; without
# them everything else is judged, and the end is 77.
# FM_VMIX_RUNS says how often in a row, three times by default.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
. tools/e2e/vmix_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || fail "$name is not built"; done
need_tools python3 ffmpeg ffprobe
if has_peer companion ok-$MODULE && has_peer node node.tar.xz; then
    need_tools xz
    use_companion
    exec python3 -I tools/e2e/vmix_daemon.py "$REF/module/dist" "${FM_VMIX_RUNS:-3}"
fi
python3 -I tools/e2e/vmix_daemon.py "" "${FM_VMIX_RUNS:-3}"
want_peer companion ok-$MODULE; want_peer node node.tar.xz
