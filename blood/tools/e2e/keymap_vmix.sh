#!/bin/sh
# Shortcut templates that vMix exported, imported into a key file by freemix-cli and pressed against the real
# freemixd. usage: keymap_vmix.sh [RUNS], three by default. Needs freemixd and freemix-cli in $FM_BIN, and the network.
# Two exports that vMix users published are fetched, each at a fixed commit, and a file that is not the one we know fails:
#  1. the keyboard of a replay operator (no licence, so it stays out of this tree);
#  2. an X-Touch controller, all MIDI (MIT, https://github.com/chabad360/vmix-to-xtouch).
. tools/e2e/lib.sh
need curl python3 sha256sum
need_binary freemixd
need_binary freemix-cli
R="$FM_WORK/exports"
mkdir -p "$R"
export_file() { # export_file NAME SHA256 URL
    curl -fsSL --retry 3 -m 60 "$3" -o "$R/$1" || fail "fetching $1"
    echo "$2  $R/$1" | sha256sum -c - >/dev/null 2>&1 || fail "$1 is not the export we know"
}
export_file keyboard.xml e6f7d5d0be88244b1fbe3156f0de65e97862728a00a80456ae1081a64ac5f4fa \
    https://raw.githubusercontent.com/yanukadeneth99/Replay-OP-Settings-Vmix/9f73a24e21f2d9d91f1a58053f9c958905fc1c8d/VMix/Keyboard.vMixShortcutTemplate.xml
export_file xtouch.xml a658f6975741b1ea7c800b9b2d2abe8c9e8e3872c98e420ef162c4777420deae \
    "https://raw.githubusercontent.com/chabad360/vmix-to-xtouch/8fe14ce751b14ea18afe51e8a712320e354de28e/X-Touch%20Universal.vMixShortcutTemplate"
python3 -B tools/e2e/keymap_vmix.py "$R" "${1:-${FM_KEYMAP_RUNS:-3}}" || fail "keymap_vmix"
