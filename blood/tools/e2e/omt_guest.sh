#!/bin/sh
# A real Chromium guest's return feed, received by OMT's own receiver.
# Needs root, freemixd and freemix-cli in $FM_BIN, chromium, certutil, ffmpeg,
# and what omt_lib.sh needs.
. tools/e2e/omt_lib.sh
if [ "${1:-}" != inside ]; then
    for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || omt_fail "$name is not built"; done
    for pair in "chromium chromium" "certutil libnss3-tools" "ffmpeg ffmpeg"; do
        set -- $pair
        command -v "$1" >/dev/null || { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends "$2"; } >"$FM_WORK/apt.log" 2>&1 || omt_fail "installing $2"
    done
    python3 -B tools/e2e/chromium_start.py --place || exit 77
    omt_tools
    omt_build
    exec unshare -n -m -u sh "$0" inside
fi
omt_inside
trap 'pkill -KILL -f "$FM_WORK/.*[.]profile" 2>/dev/null || true; omt_stop' EXIT
PYTHONPATH=tools/e2e python3 -B tools/e2e/omt_guest.py
