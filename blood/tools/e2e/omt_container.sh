#!/bin/sh
# Whether OMT video can be stored without decoding: see omt_container.py.
# Needs root, ffmpeg, and what omt_lib.sh needs.
. tools/e2e/omt_lib.sh
if [ "${1:-}" != inside ]; then
    omt_tools
    omt_build
    exec unshare -n -m -u sh "$0" inside
fi
omt_inside
python3 -P tools/e2e/omt_container.py
