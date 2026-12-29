#!/bin/sh
# Where a stream's playlist and redirects can send a real daemon, and what a login in an address does.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
command -v ffmpeg >/dev/null || { echo "FAIL this script needs ffmpeg"; exit 1; }
export PYTHONDONTWRITEBYTECODE=1
. tools/e2e/present.sh
trap 'end_own "$FM_WORK" freemixd' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
timeout --foreground 900 python3 tools/e2e/hostile_sources.py
