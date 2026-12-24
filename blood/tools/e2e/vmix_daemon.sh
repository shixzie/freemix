#!/bin/sh
# The vMix listeners of the real freemixd, with native media and a recording
# that vMix itself starts and stops: tokens, roles, the state document, 32
# subscribers through 240 cuts, Bitfocus Companion's own vMix module, a restart
# under all of them, and --vmix-tcp-role. Linux only: it reads /proc.
# Needs freemixd and freemix-cli in $FM_BIN and the network for Companion.
# FM_VMIX_RUNS says how often in a row, three times by default.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
. tools/e2e/vmix_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || fail "$name is not built"; done
install_tools python3 curl xz ffmpeg ffprobe
install_companion
exec python3 -I tools/e2e/vmix_daemon.py "$REF/module/dist" "${FM_VMIX_RUNS:-3}"
