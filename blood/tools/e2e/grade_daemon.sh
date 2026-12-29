#!/bin/sh
# Grades of a real daemon on a real disk (SW-019): .cube files of every kind come in through the agent CLI, a
# scene's layer is graded by keyframes with every curve, and what FFmpeg recorded is judged against the same
# grade set by hand, FFmpeg's own LUT filters and the ASC formula. Grades of an input, a Scene input and Program are
# judged alone and in a row, and so is a library grade that changes under what follows it. Then the daemon is
# started again, with its LUT file whole, damaged and gone.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
# OpenColorIO is a second opinion on the CDL. Without it the rest is judged first; GRADE_OCIO=0 leaves it out on purpose.
asked=${GRADE_OCIO:-1}
/usr/bin/python3 -c 'import PyOpenColorIO' 2>/dev/null || export GRADE_OCIO=0
/usr/bin/python3 tools/e2e/grade_daemon.py "$@" || fail "grades of a real daemon"
[ "$asked" = 0 ] || [ "${GRADE_OCIO:-1}" != 0 ] || lacks_packages python3-pyopencolorio
echo "PASS grade_daemon"
