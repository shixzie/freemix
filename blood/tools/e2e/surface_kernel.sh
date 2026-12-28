#!/bin/sh
# What this machine's kernel offers for MIDI and HID. Most containers refuse to load a module.
# Outside its work folder it changes the kernel's modules, and puts it back at its end.
. tools/e2e/present.sh
trap give_back EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
echo "uid $(id -u), kernel $(uname -r)"
for m in snd-seq snd-virmidi snd-rawmidi uhid; do
  if borrow_module "$m"; then echo "module $m: there"; else echo "module $m: refused: $(echo "$MODULE_SAID" | tail -1)"; fi
done
for p in /dev/snd /proc/asound /sys/class/sound /dev/uhid /dev/hidraw0 /sys/class/hidraw; do
  if [ -e "$p" ]; then echo "$p: present: $(ls "$p" 2>/dev/null | tr '\n' ' ')"; else echo "$p: absent"; fi
done
if [ -r /proc/config.gz ]; then zcat /proc/config.gz | grep -E 'CONFIG_(SOUND|SND|SND_SEQUENCER|SND_VIRMIDI|SND_RAWMIDI|UHID|HIDRAW)[ =]'; else echo "/proc/config.gz: absent"; fi
exit 0
