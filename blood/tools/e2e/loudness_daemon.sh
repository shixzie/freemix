#!/bin/sh
# Sound files on air and the loudness of the take (IN-005, AU-005, AU-010) with the real daemon: FLAC, MP3, AAC and WAV
# play one after the other on Program, and FFmpeg judges the recording: which tone, how loud, and the daemon's own EBU R128
# numbers against `ebur128` and `loudnorm`. Then the same with a limiter on Master. Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER
PYTHONPATH=tools/e2e python3 -B tools/e2e/loudness_daemon.py
