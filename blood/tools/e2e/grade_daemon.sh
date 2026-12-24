#!/bin/sh
# Grades of a real daemon on a real disk (SW-019): .cube files of every kind come in through the agent CLI, a
# scene's layer is graded by keyframes with every curve, and what FFmpeg recorded is judged against the same
# grade set by hand, FFmpeg's own LUT filters and the ASC formula. Then the daemon is started again, with its
# LUT file whole, damaged and gone.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
# OpenColorIO is a second opinion on the CDL. Without it the run fails, unless GRADE_OCIO=0 leaves it out.
if [ "${GRADE_OCIO:-1}" = 1 ] && command -v apt-get >/dev/null 2>&1 && ! /usr/bin/python3 -c 'import PyOpenColorIO' 2>/dev/null; then
    { apt-get -o DPkg::Lock::Timeout=180 update -qq; for p in python3-pyopencolorio python3-opencolorio; do
        DEBIAN_FRONTEND=noninteractive apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends $p && break; done; } >"$FM_WORK/apt.log" 2>&1 || true
fi
/usr/bin/python3 tools/e2e/grade_daemon.py "$@" || fail "grades of a real daemon"
echo "PASS grade_daemon"
