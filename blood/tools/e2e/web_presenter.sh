#!/bin/sh
# The presenter's page in a real browser (FM_WEB_BROWSER) against the real freemixd with a deck that
# LibreOffice drew.   web_presenter.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, and root for the packages.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
have() { command -v soffice pdftoppm unshare && /usr/bin/python3 -c 'import uno, numpy, PIL, lxml, pip'; }
have >/dev/null 2>&1 || {
    { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        libreoffice-impress python3-uno python3-pip python3-lxml python3-numpy python3-pil poppler-utils \
        fonts-dejavu-core util-linux procps ffmpeg; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; echo "FAIL the packages could not be installed"; exit 1; }
}
/usr/bin/python3 -m pip install --quiet --target "$FM_WORK/py" python-pptx >"$FM_WORK/pip.log" 2>&1 || { tail -5 "$FM_WORK/pip.log"; echo "FAIL python-pptx could not be installed"; exit 1; }
# LibreOffice's Python modules belong to the system's python3.
PATH="/usr/bin:$PATH"
PYTHONPATH="$FM_WORK/py"
export PATH PYTHONPATH
web_runs "${FM_WEB_RUNS:-3}" web_presenter
