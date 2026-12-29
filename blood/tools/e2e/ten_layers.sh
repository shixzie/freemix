#!/bin/sh
# The daemon records a scene of one background and ten layers that move (IN-020). Each layer has a crop, a transform, a key and
# effects of its own. The recording is compared with a picture that ten_layers.py draws itself from the numbers in the project.
# With --self-test nothing is started: the judge has to tell right pictures from wrong ones.
. tools/e2e/lib.sh
need python3
if [ "${1:-}" != --self-test ]; then
    need ffmpeg
    need_binary freemixd
    need_binary freemix-cli
fi
python3 -B tools/e2e/ten_layers.py "$@" || fail "ten layers against their reference"
echo "PASS ten_layers"
