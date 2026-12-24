#!/bin/sh
# What this machine's kernel offers for MIDI and HID. Changes nothing but a
# module load, which most containers refuse.
echo "uid $(id -u), kernel $(uname -r)"
for m in snd-seq snd-virmidi snd-rawmidi uhid; do
  if modprobe "$m" 2>/tmp/fm-modprobe; then echo "modprobe $m: loaded"; else echo "modprobe $m: refused: $(tail -1 /tmp/fm-modprobe)"; fi
done
rm -f /tmp/fm-modprobe
for p in /dev/snd /proc/asound /sys/class/sound /dev/uhid /dev/hidraw0 /sys/class/hidraw; do
  if [ -e "$p" ]; then echo "$p: present: $(ls "$p" 2>/dev/null | tr '\n' ' ')"; else echo "$p: absent"; fi
done
if [ -r /proc/config.gz ]; then zcat /proc/config.gz | grep -E 'CONFIG_(SOUND|SND|SND_SEQUENCER|SND_VIRMIDI|SND_RAWMIDI|UHID|HIDRAW)[ =]'; else echo "/proc/config.gz: absent"; fi
exit 0
