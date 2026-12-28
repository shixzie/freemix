#!/bin/sh
# IN-002: the camera adapter with the drivers of a real Linux kernel. The kernel of Debian runs in an emulated machine (QEMU, no
# KVM needed), whose cameras are `vivid`, the kernel's own test driver, and `uvcvideo` with a USB camera made of software
# (uvc_usbip.py). The adapter runs beside them; the real daemon runs outside and speaks the bridge with it over a connection.
. tools/e2e/lib.sh
need_x86 "this machine's programs run in an x86-64 guest"
need_binary freemixd; need_binary freemix-cli; need_binary freemix-adapter-uvc
for f in uvc_kernel.py uvc_usbip.py uvc_guest.sh; do [ -s "tools/e2e/$f" ] || fail "tools/e2e/$f is missing"; done
command -v qemu-system-x86_64 >/dev/null 2>&1 && command -v socat >/dev/null 2>&1 && command -v v4l2-ctl >/dev/null 2>&1 && [ -x /bin/busybox ] && command -v cpio >/dev/null 2>&1 && command -v modprobe >/dev/null 2>&1 ||
    lacks_packages qemu-system-x86 socat v4l-utils busybox-static cpio kmod xz-utils
need python3 ffmpeg curl
K="${FM_KERNEL_DIR:-/var/tmp/fm-guest-kernel}"
trust_folder "$K"
[ -s "$K/ok" ] || lacks_peer guest-kernel "a kernel in $K"
V=$(cat "$K/ok"); echo "VERSIONS kernel $V, $(qemu-system-x86_64 --version | head -1)"
for m in vivid uvcvideo vhci-hcd 9p; do modprobe -d "$K" -S "$V" --show-depends "$m" >/dev/null 2>&1 || fail "this kernel has no $m"; done

# The first program of the guest: enough drivers to see the files of this machine, read-only.
I="$FM_WORK/init"; mkdir -p "$I/bin" "$I/m" "$I/proc" "$I/sys" "$I/dev" "$I/r"; cp /bin/busybox "$I/bin/busybox"
: >"$I/m/list"
for m in virtio_pci virtio_net 9pnet_virtio 9p; do modprobe -d "$K" -S "$V" --show-depends "$m"; done | sed -n 's/^insmod \([^ ]*\).*/\1/p' | awk '!seen[$0]++' | while read -r f; do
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
\$B ip link set lo up; \$B ip addr add 10.0.2.15/24 dev eth0; \$B ip link set eth0 up
\$B chroot /r /bin/sh "$(pwd)/tools/e2e/uvc_guest.sh" "$K" "$V" "$FM_BIN" "$FM_WORK" "$(pwd)/tools/e2e"
\$B poweroff -f
X
chmod +x "$I/init"; chmod -R go+rX "$I"
(cd "$I" && find . | cpio -o -H newc 2>/dev/null | gzip -1) >"$FM_WORK/initrd"
pick_ports
exec_code=0
/usr/bin/python3 -B tools/e2e/uvc_kernel.py "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$K/boot/vmlinuz-$V" "$FM_WORK/initrd" || exec_code=$?
exit "$exec_code"
