#!/bin/sh
# The presenter's page in a real browser (FM_WEB_BROWSER) against the real freemixd with a deck that
# LibreOffice drew.   web_presenter.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
have() { command -v soffice pdftoppm unshare && /usr/bin/python3 -c 'import uno, numpy, PIL, lxml'; }
have >/dev/null 2>&1 || lacks_packages libreoffice-impress python3-uno python3-lxml python3-numpy python3-pil poppler-utils fonts-dejavu-core util-linux procps ffmpeg
want_peer pptx pptx
# LibreOffice's Python modules belong to the system's python3.
PATH="/usr/bin:$PATH"
PYTHONPATH="$FM_PEERS/pptx"
export PATH PYTHONPATH
web_runs "${FM_WEB_RUNS:-3}" web_presenter
