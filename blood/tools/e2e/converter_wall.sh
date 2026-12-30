#!/bin/sh
# Slide converters without a network where the system forbids namespaces: the real LibreOffice and poppler behind our own
# filter, a listener that hears a linked picture without it and nothing with it, a converter that was taken over and tries the
# account's files and other programs, the real freemixd with a deck, and one in a font that only fontconfig's settings name. The files need a kernel with Landlock (Linux 5.13).
# `unshare` is replaced by one that fails, so that this shows the same on a machine that allows namespaces. Linux only.
# Needs freemixd and freemix-cli built; no root where the packages are installed.   usage: converter_wall.sh
. tools/e2e/lib.sh
need_binary freemixd
need_binary freemix-cli
need python3 ffmpeg ffprobe fc-list pdffonts
[ "$(uname -s)" = Linux ] || lacks "Linux"
command -v soffice >/dev/null 2>&1 && command -v pdftoppm >/dev/null 2>&1 || lacks "soffice and pdftoppm (packages libreoffice-impress-nogui and poppler-utils)"
mkdir -p "$FM_WORK/run"
RUN="$FM_WORK/run" timeout --foreground 400 /usr/bin/python3 tools/e2e/converter_wall.py || fail "converter wall"
pass "converter_wall"
