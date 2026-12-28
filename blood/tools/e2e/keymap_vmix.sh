#!/bin/sh
# Shortcut templates that vMix exported, imported into a key file by freemix-cli and pressed against the real
# freemixd. usage: keymap_vmix.sh [RUNS], three by default. Needs freemixd and freemix-cli in $FM_BIN, and vmix-exports of
# tools/ci/peers.sh. Those are two exports that vMix users published, each at a fixed commit, and a file that is not the one we know fails:
#  1. the keyboard of a replay operator (no licence, so it stays out of this tree);
#  2. an X-Touch controller, all MIDI (MIT, https://github.com/chabad360/vmix-to-xtouch).
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
R="$FM_WORK/exports"
mkdir -p "$R"
for one in keyboard xtouch; do peer_file vmix-exports $one.xml; cp "$PEER_FILE" "$R/"; done
python3 -B tools/e2e/keymap_vmix.py "$R" "${1:-${FM_KEYMAP_RUNS:-3}}" || fail "keymap_vmix"
