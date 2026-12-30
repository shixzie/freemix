#!/bin/sh
# Boots the oldest Linux and the oldest processor that FreeMix promises, in QEMU without hardware help, with the
# oldest C library, from the release that package_linux.sh made: every program starts, doctor runs, and a daemon
# with simulated media answers. Then a processor without AVX2, where `start` must refuse in words.
# tools/ci/peers.sh fetches the kernel of Ubuntu 20.04 and the system. Needs QEMU. Slow: every instruction is emulated.
. tools/e2e/lib.sh
need_x86 "it boots an x86-64 kernel and processor with this machine's programs inside"
OUT="${FM_RELEASE:-$FM_BIN/../release}"
[ -s "$OUT/freemix-linux.tar.xz" ] || fail "$OUT/freemix-linux.tar.xz is missing: run package_linux.sh first"
want_root "to unpack a system with its owners"
umask 022
if ! command -v qemu-system-x86_64 >/dev/null || ! command -v cpio >/dev/null || [ ! -x /bin/busybox ]; then
    lacks_packages qemu-system-x86 cpio busybox-static
fi
need qemu-system-x86_64 cpio python3 dpkg-deb gzip
[ -x /bin/busybox ] || fail "needs busybox"
KERNEL=$(sed -n 's/^pub const OLDEST_KERNEL: (u64, u64) = (\([0-9]*\), \([0-9]*\))/\1.\2/p' pkgs/install/release.blood)
[ "$KERNEL" = 5.4 ] || fail "this script boots Linux 5.4, but FreeMix promises '$KERNEL'"

want_peer old-kernel system.tar
cp "$FM_PEERS/old-kernel/kernel.deb" "$FM_WORK/kernel.deb"
mkdir "$FM_WORK/kernel" "$FM_WORK/root"
dpkg-deb -x "$FM_WORK/kernel.deb" "$FM_WORK/kernel"
image=$(find "$FM_WORK/kernel/boot" -name 'vmlinuz-*' | head -1)
[ -n "$image" ] || fail "no kernel in the package"

tar -xpf "$FM_PEERS/old-kernel/system.tar" -C "$FM_WORK/root" || fail "the system with the oldest C library"
rm -rf "$FM_WORK/root/usr/share/locale" "$FM_WORK/root/usr/lib/locale" "$FM_WORK/root/usr/lib64/python3.9" "$FM_WORK/root/var/lib/rpm"
mkdir -p "$FM_WORK/root/opt" "$FM_WORK/root/proc" "$FM_WORK/root/sys" "$FM_WORK/root/dev"
tar -xJf "$OUT/freemix-linux.tar.xz" -C "$FM_WORK/root/opt"
cp /bin/busybox "$FM_WORK/root/busybox"
[ -c "$FM_WORK/root/dev/console" ] || mknod -m 600 "$FM_WORK/root/dev/console" c 5 1
cat >"$FM_WORK/root/init" <<'I'
#!/busybox sh
export PATH=/usr/bin:/bin:/opt/freemix/bin HOME=/root LC_ALL=C.UTF-8
b=/busybox
$b mount -t proc proc /proc; $b mount -t sysfs sys /sys; $b mount -t devtmpfs dev /dev; $b mount -t tmpfs tmp /tmp
$b ip link set lo up
echo "FM kernel $($b uname -r)"
echo "FM libc $(ldd --version | head -1)"
echo "FM processor $($b sed -n 's/^model name.*: //p' /proc/cpuinfo | $b head -1)"
if $b grep -qw avx2 /proc/cpuinfo; then
    for p in /opt/freemix/bin/*; do
        n=${p##*/}
        case "$($p --version 2>&1 | $b head -1)" in "$n "*) echo "FM starts $n" ;; *) echo "FM dead $n" ;; esac
    done
    freemix-cli doctor --json >/tmp/doctor 2>&1
    echo "FM doctor $($b tr -d '\n' </tmp/doctor | $b sed 's/.*"check":"system.kernel","state":"\([a-z]*\)".*/\1/' | $b cut -c1-60)"
    /opt/freemix/lib/freemix/start /root/state --sim --listen 127.0.0.1:18870 --control-listen 127.0.0.1:18871 >/tmp/sim 2>&1 &
    pid=$!
    n=0
    while [ $n -lt 300 ]; do
        key=$($b sed -n 's/^FREEMIX_VIEWER_TOKEN=//p' /root/state/tokens 2>/dev/null)
        [ -n "$key" ] && $b wget -q -O /tmp/status --header "Authorization: Bearer $key" http://127.0.0.1:18870/api/status 2>/dev/null && [ -s /tmp/status ] && break
        n=$((n + 1)); $b sleep 1
    done
    if [ -s /tmp/status ]; then echo "FM daemon answers"; else echo "FM daemon silent"; $b tail -5 /tmp/sim; fi
    kill -TERM $pid; wait $pid; echo "FM daemon ends $?"
else
    /opt/freemix/lib/freemix/start /root/state >/tmp/said 2>&1; echo "FM start $? $($b grep "^freemix start" /tmp/said)"
    freemixd --version >/tmp/said 2>&1; echo "FM freemixd $?"
fi
echo "FM done"
$b sync; $b poweroff -f
I
chmod 755 "$FM_WORK/root/init"
(cd "$FM_WORK/root" && find . -xdev | cpio -o -H newc --quiet | gzip -1) >"$FM_WORK/initrd" || fail "the system for the machine"
rm -rf "$FM_WORK/kernel.deb" "$FM_WORK/root"

# machine PROCESSOR: what the machine said, in $FM_WORK/said
machine() {
    timeout --foreground "$2" qemu-system-x86_64 -accel tcg,thread=multi -smp 4 -m 4096 -cpu "$1" -kernel "$image" -initrd "$FM_WORK/initrd" \
        -append "console=ttyS0 quiet panic=-1 rdinit=/init" -nographic -no-reboot -nic none </dev/null >"$FM_WORK/raw" 2>&1 || true
    tr -d '\r' <"$FM_WORK/raw" | sed -n 's/^.*FM /FM /p' >"$FM_WORK/said"
    grep -q '^FM done' "$FM_WORK/said" || { tail -20 "$FM_WORK/raw"; fail "the machine with $1 did not finish"; }
}
machine Haswell-noTSX 600
cat "$FM_WORK/said"
grep -q '^FM kernel 5\.4\.' "$FM_WORK/said" || fail "another kernel"
[ "$(grep -c '^FM starts ' "$FM_WORK/said")" = "$(tar -tJf "$OUT/freemix-linux.tar.xz" | grep -c '/bin/.')" ] && ! grep -q '^FM dead' "$FM_WORK/said" || fail "not every program starts"
grep -q '^FM doctor ok' "$FM_WORK/said" || fail "doctor does not accept this kernel"
grep -q '^FM daemon answers' "$FM_WORK/said" && grep -q '^FM daemon ends 0' "$FM_WORK/said" || fail "the daemon"
pass "on Linux 5.4 with glibc 2.34 and an Intel Haswell every program starts and a daemon with simulated media answers"
machine SandyBridge 300
cat "$FM_WORK/said"
grep -q '^FM start 126 .*lacks avx2' "$FM_WORK/said" || fail "start does not refuse a processor without AVX2 in words"
! grep -q '^FM freemixd 0' "$FM_WORK/said" || fail "freemixd runs without AVX2, so INSTALL.md is wrong"
pass "a processor without AVX2 is refused in words"
echo "PASS oldest_kernel"
