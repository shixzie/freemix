#!/bin/sh
# Cuts the power of the disk under the real daemon at random moments while real clients edit and a recorder runs, and
# checks what is there afterwards. The disk is a block device of our own (power_disk.py) with ext4 on it, which loses,
# reorders and tears what was not flushed. It first proves itself: a writer without fsync must lose lines on it.
# Linux with root, FUSE and loop devices. FM_POWER_CUTS changes the number of cuts, and
# FM_POWER_DISKS="1 2" takes only these of the four disks, for a machine on which all of them need more than 15 minutes.
# Outside its work folder it changes the loop devices, and puts it back at its end.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
command -v mkfs.ext4 >/dev/null 2>&1 || lacks_packages e2fsprogs
borrow_disks
started=$(date +%s)
python3 -B tools/e2e/power_disk.py prove "$FM_WORK" || fail "the disk does not behave like one that loses its cache"
# And the judge proves itself: it must find losses when the same daemon's flushes do nothing.
printf 'int fsync(int f){return 0;}\nint fdatasync(int f){return 0;}\nint syncfs(int f){return 0;}\n' >"$FM_WORK/no_flush.c"
cc -shared -fPIC -o "$FM_WORK/no_flush.so" "$FM_WORK/no_flush.c" || fail "no C compiler for the control run"
mkdir "$FM_WORK/control"
FM_NO_FLUSH="$FM_WORK/no_flush.so" python3 -B tools/e2e/daemon_judge.py power "$FM_BIN" "$FM_WORK/control" 16 >"$FM_WORK/control.log" 2>&1 &&
    fail "a daemon without flushes passes, so this proves nothing"
echo "   without flushes, 16 cuts: $(grep -o 'anomalies=[0-9]*' "$FM_WORK/control.log" | tail -1)"
grep -m4 ' like: ' "$FM_WORK/control.log" | cut -c1-240
bad=0
python3 -B tools/e2e/daemon_judge.py power "$FM_BIN" "$FM_WORK" "${FM_POWER_CUTS:-200}" || bad=1
echo "seconds=$(($(date +%s) - started))"
[ "$bad" = 0 ] || fail "daemon_power: see the anomalies above"
pass "daemon_power"
