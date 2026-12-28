#!/bin/sh
# MIDI timecode through a real ALSA MIDI port. This machine's kernel may have none, so the kernel of Debian runs in an
# emulated machine (QEMU, no KVM needed) with snd-virmidi: the daemon opens /dev/snd/midiC0D0 there, and mido is on the
# other side of the kernel's sequencer. The port is also taken away and given back by the driver, as with a pulled cable.
# Needs the built freemixd and freemix-cli; installs the rest. The emulated machine is slow: no picture is judged here.
. tools/e2e/lib.sh
need_x86 "this machine's programs run in an x86-64 guest"
need_binary freemixd
need_binary freemix-cli
[ -s tools/e2e/mtc_kernel.py ] || fail "tools/e2e/mtc_kernel.py is missing"
export DEBIAN_FRONTEND=noninteractive
have() { command -v "$1" >/dev/null 2>&1; }
{ have qemu-system-x86_64 && have cpio && have modprobe && have depmod && have xz && [ -x /bin/busybox ] && [ -e /usr/lib/x86_64-linux-gnu/libasound.so.2 ]; } || {
    [ "$(id -u)" = 0 ] && have apt-get || fail "this script needs qemu-system-x86_64, busybox (static), cpio, kmod, xz and libasound2"
    apt-get update -qq >/dev/null 2>&1 || true
    apt-get install -y -qq --no-install-recommends qemu-system-x86 busybox-static cpio kmod xz-utils libasound2 >"$FM_WORK/apt.log" 2>&1 ||
        apt-get install -y -qq --no-install-recommends qemu-system-x86 busybox-static cpio kmod xz-utils libasound2t64 >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; fail "packages"; }
}
need python3 ffmpeg qemu-system-x86_64
MTC_TOOLS=${MTC_TOOLS:-/root/mtc-tools/lib}
[ -f "$MTC_TOOLS/mtc_reference.py" ] || sh tools/e2e/mtc_tools.sh || fail "the MIDI timecode reference cannot be installed"
# mido's own way to ALSA's sequencer.
[ -d "$MTC_TOOLS/rtmidi" ] || python3 -m pip install -q --target "$MTC_TOOLS" python-rtmidi==1.5.8 >"$FM_WORK/pip.log" 2>&1 || { tail -5 "$FM_WORK/pip.log"; fail "python-rtmidi"; }

K="${FM_KERNEL_DIR:-/var/tmp/fm-guest-kernel}"
if [ ! -s "$K/ok" ]; then
    rm -rf "$K"; mkdir -p "$K"
    P=$(apt-cache depends linux-image-amd64 | sed -n 's/.*Depends: \(linux-image-[0-9][^ ]*\)$/\1/p' | head -1)
    [ -n "$P" ] || fail "no kernel package is known here"
    (cd "$K" && apt-get download "$P" >/dev/null 2>&1 && dpkg-deb -x ./*.deb . && rm -f ./*.deb) || fail "the kernel package $P"
    V=$(ls "$K"/usr/lib/modules 2>/dev/null || ls "$K"/lib/modules)
    [ -d "$K/lib/modules" ] || ln -s usr/lib "$K/lib"
    depmod -b "$K" "$V" || fail "depmod"
    echo "$V" >"$K/ok"
fi
V=$(cat "$K/ok")
echo "VERSIONS kernel $V, $(qemu-system-x86_64 --version | head -1)"
for m in snd-virmidi snd-seq 9p; do modprobe -d "$K" -S "$V" --show-depends "$m" >/dev/null 2>&1 || fail "this kernel has no $m"; done

for row in "25 25 1" "30 30000 1001"; do
    set -- $row
    "$FM_BIN/freemix-cli" new "$FM_WORK/show$1.freemix" >/dev/null || fail "a new show"
    python3 -I - "$FM_WORK/show$1.freemix/project.json" "$2" "$3" <<'P' || fail "the show's rate"
import json, sys
path, num, den = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
whole = json.load(open(path))
rate = {"num": num, "den": den}
s = whole["project"]["settings"]
s["frame_rate"] = rate
s["video"].update(dims={"width": 128, "height": 72}, rate=rate)
json.dump(whole, open(path, "w"))
P
done

# The first program of the guest: enough drivers to see the files of this machine, read-only.
I="$FM_WORK/init"
mkdir -p "$I/bin" "$I/m" "$I/proc" "$I/sys" "$I/dev" "$I/r"
cp /bin/busybox "$I/bin/busybox"
for m in virtio_pci 9pnet_virtio 9p; do modprobe -d "$K" -S "$V" --show-depends "$m"; done | sed -n 's/^insmod \([^ ]*\).*/\1/p' | awk '!seen[$0]++' | while read -r f; do
    n=$(basename "$f" .xz)
    case "$f" in *.xz) xz -dc "$f" >"$I/m/$n" ;; *) cp "$f" "$I/m/$n" ;; esac
    echo "$n" >>"$I/m/list"
done
cat >"$I/init" <<X
#!/bin/busybox sh
B=/bin/busybox
\$B mount -t proc none /proc; \$B mount -t sysfs none /sys; \$B mount -t devtmpfs none /dev
for m in \$(\$B cat /m/list); do \$B insmod /m/\$m; done
\$B mount -t 9p -o trans=virtio,version=9p2000.L,msize=262144,ro,cache=loose root /r || \$B poweroff -f
for d in proc sys dev; do \$B mount --rbind /\$d /r/\$d; done
\$B mount -t tmpfs none /r/run; \$B mount -t tmpfs none /r/tmp
\$B ip link set lo up
\$B chroot /r /usr/bin/env PATH=/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/tmp "MTC_TOOLS=$MTC_TOOLS" "FM_BIN=$FM_BIN" "SHOWS=$FM_WORK" "KERNEL_DIR=$K" "KERNEL_VERSION=$V" \\
    "$(command -v python3)" -B "$(pwd)/tools/e2e/mtc_kernel.py"
\$B poweroff -f
X
chmod +x "$I/init"
(cd "$I" && find . | cpio -o -H newc 2>/dev/null | gzip -1) >"$FM_WORK/initrd"
timeout 800 qemu-system-x86_64 -M q35 -cpu max -accel tcg,thread=multi -smp 4 -m 6144 -nographic -no-reboot -nodefaults -serial stdio \
    -kernel "$K/boot/vmlinuz-$V" -initrd "$FM_WORK/initrd" -append "console=ttyS0 quiet panic=-1" \
    -virtfs local,path=/,mount_tag=root,security_model=none,readonly=on,multidevs=remap </dev/null 2>&1 | tr -d '\r' | tee "$FM_WORK/console"
grep -q '^PASS mtc_kernel' "$FM_WORK/console" || fail "the emulated machine did not pass"
