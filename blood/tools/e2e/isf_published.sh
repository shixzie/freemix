#!/bin/sh
# VJ-002. What the shaders do that people already have: the forms of header, output pass and vertex shader that published
# ISF files use, in files of our own, and a published set where FM_ISF_SET names a directory with one.
# Get the set with: git clone https://github.com/vidvox/ISF-Files; its directory ISF has the files. None of them is here.
set -eu
: "${FM_BIN:?needs the directory with freemix-fx-host and freemix-fx-probe}" "${FM_WORK:?needs a work directory}"
# Each helper ends with its scan or its picture. The limits are for one that does not.
timeout -k 5 150 python3 -I tools/e2e/isf_published.py own "$FM_BIN/freemix-fx-host" "$FM_BIN/freemix-fx-probe" "$FM_WORK"
echo 'PASS ISF forms: 7 files of our own drawn exactly, 4 refused with their reason'
if [ -z "${FM_ISF_SET:-}" ]; then
    echo 'SKIPPED the published set: FM_ISF_SET names no directory. Nothing is said about those files.'
    exit 0
fi
timeout -k 5 900 python3 -I tools/e2e/isf_published.py set "$FM_BIN/freemix-fx-host" "$FM_BIN/freemix-fx-probe" "$FM_WORK" "$FM_ISF_SET"
echo 'PASS the published ISF set'
