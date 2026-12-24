#!/bin/sh
# The processors of a strip in the real daemon (AU-005): high-pass, equaliser, gate, expander, compressor, limiter and delay,
# each on a strip of its own with a tone of its own, all heard in one recording of Program and held against the formula.
# Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
python3 -B tools/e2e/strip_dsp_daemon.py
