#!/bin/sh
# Checks what mtc_daemon.sh compares with, which tools/ci/peers.sh fetches: evidence only, never shipped.
# mido (MIT) splits and reads MIDI bytes; timecode_tools by Jeff Mikels makes and reads the eight pieces of a label.
. tools/e2e/lib.sh
need python3
want_peer mtc-tools lib/mtc_reference.py
D="$FM_PEERS/mtc-tools"
PYTHONPATH="$D/lib" python3 -c 'import mido, mtc_reference; assert mido.parse([0xF1, 0x35]).frame_value == 5' || fail "they do not run"
echo "PASS mtc_tools"
