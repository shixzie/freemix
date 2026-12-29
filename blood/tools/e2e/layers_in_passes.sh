#!/bin/sh
# The daemon records two scenes of 33 layers at 1920x1080 and two of 10 in UHD, each on Program and through a fade. Their pictures do
# not fit in memory together, so they are drawn in parts. Every picture of the recording must have the colours of all layers.
# With --self-test nothing is started: the judge has to tell right pictures from wrong ones.
. tools/e2e/lib.sh
need python3
if [ "${1:-}" != --self-test ]; then
    need ffmpeg
    need_binary freemixd
    need_binary freemix-cli
fi
python3 -B tools/e2e/layers_in_passes.py "$@" || fail "scenes of many layers"
echo "PASS layers_in_passes"
