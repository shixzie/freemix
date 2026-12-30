#!/bin/sh
# Disks that can neither link files nor swap two of them: what the daemon, doctor and an export say, and that the
# control surface file is saved there all the same. Real msdos and vfat disks, and exFAT if mount.exfat-fuse is there.
# Needs root, loop devices, the built freemixd and freemix-cli, ffmpeg with libx264, python3 and mediamtx of tools/ci/peers.sh.
# Outside its work folder it changes the loop devices, and puts it back at its end.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 mkfs.vfat losetup
want_root "to mount disks"
borrow_disks
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
python3 -B -u tools/e2e/unsafe_disk.py || fail "unsafe_disk: see above"
pass "unsafe_disk"
