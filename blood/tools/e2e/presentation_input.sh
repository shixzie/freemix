#!/bin/sh
# Slide decks as inputs of the real freemixd: decks made by python-pptx and by LibreOffice are drawn by the
# installed LibreOffice with poppler or MuPDF, and judged against LibreOffice's own PNG export of each slide,
# as files and on Program. Then notes, a restart, a file that changes on air, hostile decks and missing programs.
# Needs freemixd and freemix-cli built, and root for the packages.   usage: presentation_input.sh [RUNS]
. tools/e2e/lib.sh
need_binary freemixd
need_binary freemix-cli
need ffmpeg ffprobe
have() { command -v soffice pdftoppm mutool unshare && dpkg -s libreoffice-impress python3-uno fonts-dejavu-core && /usr/bin/python3 -c 'import uno, numpy, PIL, lxml, pip'; }
have >/dev/null 2>&1 || {
    { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        libreoffice-impress python3-uno python3-pip python3-lxml python3-numpy python3-pil poppler-utils mupdf-tools \
        fonts-dejavu-core util-linux procps; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; fail "the packages could not be installed"; }
}
# Debian has no package of python-pptx.
/usr/bin/python3 -m pip install --quiet --target "$FM_WORK/py" python-pptx >"$FM_WORK/pip.log" 2>&1 || { tail -5 "$FM_WORK/pip.log"; fail "python-pptx could not be installed"; }
PYTHONPATH="$FM_WORK/py"
export PYTHONPATH
soffice --version | head -1
pdftoppm -v 2>&1 | head -1
mutool -v 2>&1 | head -1
/usr/bin/python3 -c 'import pptx; print("python-pptx", pptx.__version__)'
runs="${1:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    RUN="$FM_WORK/run-$n"
    mkdir -p "$RUN"
    RUN="$RUN" timeout 280 /usr/bin/python3 tools/e2e/presentation_input.py || fail "presentation input run $n"
    rm -rf "$RUN"
    pass "presentation input run $n of $runs"
    n=$((n + 1))
done
pass "presentation_input"
