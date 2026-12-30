#!/bin/sh
# Cues with a movie, a title text and a follow-up on the real daemon (RC-017): what `cue preview` says before each of
# twenty GOs, pressed and armed in turn, is what the recording of Program, the title and the cue list then show.
# Needs freemixd and freemix-cli built in this slot, and ffmpeg.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
timeout --foreground 420 python3 -B tools/e2e/schedule_cues_media.py || fail "schedule_cues_media: see above"
pass "schedule_cues_media"
