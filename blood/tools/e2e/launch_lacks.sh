#!/bin/sh
# A daemon whose FFmpeg has no SRT, no RTMPS and no HEVC encoder, as Homebrew's ordinary FFmpeg has no SRT. The show starts, records
# and publishes the rest; each part that cannot be made is failed from the start on, and the log says what is missing.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/launch_lacks.py
