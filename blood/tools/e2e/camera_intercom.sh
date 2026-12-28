#!/bin/sh
# An intercom for camera operators whose cameras are network sources (AU-008): camera A comes and gets its return over
# OMT, from and to libomtnet, camera B over SRT, from and to FFmpeg. Each return carries whoever talks to that camera,
# the other camera's operator too, but never its own microphone, and nothing of it is on air.
#   FM_RUNS (3) times over. Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with SRT, and for camera A root and what omt_lib.sh needs.
# Without that camera B is judged alone, and the end is 77.
. tools/e2e/omt_lib.sh
if [ "${1:-}" != inside ]; then
    for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || omt_fail "$name is not built"; done
    ffmpeg -hide_banner -protocols 2>/dev/null | grep -qw srt || { echo "NEEDS an FFmpeg with srt; $(command -v ffmpeg) has none"; exit 77; }
    if omt_or_not; then
        [ "$(id -u)" = 0 ] || OMT_LACKS="NEEDS root, for a network of its own"
    fi
    case "$OMT_LACKS" in
        PASS*) echo "$OMT_LACKS"; exec unshare -n -m -u sh "$0" inside ;;
    esac
    export REF FM_WITHOUT_OMT=1
    PYTHONPATH=tools/e2e python3 -B tools/e2e/camera_intercom.py
    echo "$OMT_LACKS"; exit 77
fi
hostname omt-host
omt_inside
export PYTHONPATH=tools/e2e
python3 -B tools/e2e/camera_intercom.py
