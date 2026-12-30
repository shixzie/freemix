#!/bin/sh
# Slide decks as inputs of the real freemixd. First what needs no LibreOffice: PDFs of known colours drawn by poppler or
# MuPDF, turned, changed and broken on air, a restart, and files that are refused. Then decks made by python-pptx and by
# LibreOffice, drawn by the installed LibreOffice and judged against its own PNG export of each slide, as files and on
# Program, with notes, hostile decks and missing programs. What a missing program leaves out is named at the end, with 77.
# Needs freemixd and freemix-cli built.   usage: presentation_input.sh [RUNS]
. tools/e2e/lib.sh
need_binary freemixd
need_binary freemix-cli
need ffmpeg ffprobe python3 unshare ps
runs="${1:-3}"

FM_PDF_TOOLS=""
! command -v pdftoppm >/dev/null 2>&1 || FM_PDF_TOOLS=poppler
! command -v mutool >/dev/null 2>&1 || FM_PDF_TOOLS="${FM_PDF_TOOLS:+$FM_PDF_TOOLS,}MuPDF"
[ -n "$FM_PDF_TOOLS" ] || lacks_packages poppler-utils mupdf-tools
export FM_PDF_TOOLS
some() { # SECONDS PYTHON WHAT: each run in a folder of its own
    n=1
    while [ "$n" -le "$runs" ]; do
        RUN="$FM_WORK/run-$n"
        mkdir -p "$RUN"
        RUN="$RUN" timeout --foreground "$1" /usr/bin/python3 -B "tools/e2e/$2" || fail "$3 run $n"
        rm -rf "$RUN"
        pass "$3 run $n of $runs"
        n=$((n + 1))
    done
}
some 280 presentation_pdf.py "PDF decks with $FM_PDF_TOOLS"

IMPRESS=libreoffice-impress # Debian and Ubuntu have the same without windows as another package
! has_package libreoffice-impress-nogui || IMPRESS=libreoffice-impress-nogui
have() { command -v soffice pdftoppm mutool && has_package "$IMPRESS" && has_package python3-uno && has_package fonts-dejavu-core && /usr/bin/python3 -c 'import uno, numpy, PIL, lxml'; }
have >/dev/null 2>&1 || lacks_packages "$IMPRESS" python3-uno python3-lxml python3-numpy python3-pil poppler-utils mupdf-tools fonts-dejavu-core
# Debian has no package of python-pptx.
want_peer pptx pptx
PYTHONPATH="$FM_PEERS/pptx"
export PYTHONPATH
soffice --version | head -1
pdftoppm -v 2>&1 | head -1
mutool -v 2>&1 | head -1
/usr/bin/python3 -c 'import pptx; print("python-pptx", pptx.__version__)'
some 280 presentation_input.py "presentation input"
pass "presentation_input"
