#!/bin/sh
# Two analysers over the whole tree, each against its baseline: bandage (goes by name) and `blood lint` (resolves names).
#   tools/e2e/quality.sh            a finding that the baselines do not hold fails; prints what is left to work off
#   tools/e2e/quality.sh lower      takes findings that are gone out of both baselines; never adds one
#   tools/e2e/quality.sh accept     records today's findings, new ones too (the coordinator's, with a reason in the commit)
# Run it from blood/. FM_WORK is an empty scratch directory. Reports stay in $FM_WORK/quality.
# The first lint of a database takes about three minutes and 6.5 GiB; with nothing changed it takes less than a second.
set -eu
: "${FM_WORK:?set FM_WORK to an empty scratch directory}"
PATH="$PATH:/root/fm/bin"; export PATH
command -v bandage >/dev/null 2>&1 || { echo "FAIL: bandage is not installed here (expected /root/fm/bin/bandage), so nothing was judged"; exit 1; }
command -v blood >/dev/null 2>&1 || { echo "FAIL: blood is not installed here, so nothing was judged"; exit 1; }
command -v python3 >/dev/null 2>&1 || { echo "FAIL: this script needs python3"; exit 1; }
exec python3 -B -P tools/e2e/quality.py "${1:-gate}" "$FM_WORK/quality" "${QUALITY_DB:-$FM_WORK/../db}"
