#!/bin/sh
# MIDI timecode drives a real daemon through a pseudo-terminal in place of a MIDI device, and the daemon sends its own.
# The judges are mido and timecode_tools for MIDI, and ltcdump for the show's time in the recording.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3, and the right to
# make a mount namespace: the daemon looks for devices in /proc/asound and /dev/snd only.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 unshare mount
need_binary freemixd
need_binary freemix-cli
LTC_TOOLS=${LTC_TOOLS:-/root/ltc-tools/bin}
MTC_TOOLS=${MTC_TOOLS:-/root/mtc-tools/lib}
export LTC_TOOLS MTC_TOOLS
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || sh tools/e2e/ltc_tools.sh || fail "ltcgen and ltcdump cannot be built"
[ -x "$LTC_TOOLS/ltcgen" ] && [ -x "$LTC_TOOLS/ltcdump" ] || fail "ltcgen and ltcdump are not in $LTC_TOOLS"
[ -f "$MTC_TOOLS/mtc_reference.py" ] || sh tools/e2e/mtc_tools.sh || fail "the MIDI timecode reference cannot be installed"
[ -f "$MTC_TOOLS/mtc_reference.py" ] || fail "the MIDI timecode reference is not in $MTC_TOOLS"
if [ -e /proc/asound ]; then echo "  this kernel has ALSA; the script still uses its own devices"; else echo "  this kernel has no ALSA: no real or virtual MIDI port"; fi
mkdir "$FM_WORK/snd" "$FM_WORK/asound" "$FM_WORK/realproc"
unshare -m sh -c '
    set -e
    mount --make-rprivate /
    mount --rbind /proc "$FM_WORK/realproc"
    mount -t tmpfs none /proc
    for e in "$FM_WORK"/realproc/[a-z]*; do n=${e##*/}; [ "$n" = asound ] || ln -s "$e" "/proc/$n"; done
    ln -s "$FM_WORK/asound" /proc/asound
    mkdir -p /dev/snd
    mount --bind "$FM_WORK/snd" /dev/snd
    exec python3 -B tools/e2e/mtc_daemon.py
'
