#!/bin/sh
# Admits a file, an SRT sender and an OMT sender into a daemon that is on air and
# recording, without a restart (IN-026), and judges the recording by a frame
# counter that is burnt into the running source. Needs freemixd, freemix-cli and
# freemix-omt-probe in $FM_BIN, ffmpeg and python3.
#   ADMIT_SOAK_S=1800   instead: random edits for so many seconds (ADMIT_SEED=1)
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_ffmpeg srt
for name in freemixd freemix-cli freemix-omt-probe; do need_binary "$name"; done
if [ -n "${ADMIT_SOAK_S:-}" ]; then
    python3 -I tools/e2e/admit_sources.py "$FM_BIN" "$FM_WORK" soak "$ADMIT_SOAK_S" "${ADMIT_SEED:-1}" || fail "admission soak"
    pass "admission soak"
else
    python3 -I tools/e2e/admit_sources.py "$FM_BIN" "$FM_WORK" show || fail "sources admitted on air"
    pass "sources admitted on air"
fi
