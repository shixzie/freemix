#!/bin/sh
# What this installation of FFmpeg can actually do. This does not test the daemon.
set -eu
exec python3 -B tools/e2e/codec_survey.py "$@"
