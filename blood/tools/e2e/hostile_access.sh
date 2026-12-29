#!/bin/sh
# Requests, origins, roles, limits and secrets at the ports of a real daemon that shows and records.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
command -v ffmpeg >/dev/null || { echo "FAIL this script needs ffmpeg"; exit 1; }
export PYTHONDONTWRITEBYTECODE=1
. tools/e2e/present.sh
trap 'end_own "$FM_WORK" freemixd' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
timeout --foreground 800 python3 tools/e2e/hostile_access.py
