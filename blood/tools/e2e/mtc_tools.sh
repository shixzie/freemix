#!/bin/sh
# Puts what mtc_daemon.sh compares with into /root/mtc-tools: evidence only, never shipped.
# mido (MIT) splits and reads MIDI bytes; timecode_tools by Jeff Mikels makes and reads the eight pieces of a label.
. tools/e2e/lib.sh
command -v git >/dev/null || { apt-get update -q && apt-get install -y -q git; } >/dev/null 2>&1 || true
need git python3
D=/root/mtc-tools
C=b420a8d497376cf84beb499a39fc5970d9f14c25
python3 -m pip --version >/dev/null 2>&1 || { apt-get update -q && apt-get install -y -q python3-pip; } >/dev/null 2>&1 || fail "pip"
python3 -m pip install -q --upgrade --target "$D/lib" mido==1.3.3 timecode==1.4.1 >"$FM_WORK/pip.log" 2>&1 || { tail -5 "$FM_WORK/pip.log"; fail "mido"; }
if [ ! -d "$D/src/.git" ]; then rm -rf "$D/src"; git clone -q https://github.com/jeffmikels/timecode_tools "$D/src" || fail "timecode_tools sources"; fi
git -C "$D/src" checkout -q "$C" || fail "timecode_tools is not at $C"
cp "$D/src/tools.py" "$D/lib/mtc_reference.py"
PYTHONPATH="$D/lib" python3 -c 'import mido, mtc_reference; assert mido.parse([0xF1, 0x35]).frame_value == 5' || fail "they do not run"
echo "PASS mtc_tools"
