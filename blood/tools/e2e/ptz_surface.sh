#!/bin/sh
# IN-028, RC-005: buttons of a MIDI controller move and stop a PTZ camera through the real daemon. The controller is a
# pseudo-terminal and the camera a model on the network. Only this script and the daemon see that controller: they run in a mount
# namespace of their own, where /dev/snd and /proc/asound are folders of the scratch directory. Needs root for that; loads no
# kernel module and changes nothing outside.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli
need python3 unshare mount
[ "$(id -u)" = 0 ] || lacks "root: it makes a mount namespace"
[ -d /dev/snd ] || lacks "a folder /dev/snd to mount over"
pick_ports
mkdir -p "$FM_WORK/snd" "$FM_WORK/asound" "$FM_WORK/realproc" "$FM_WORK/newproc"
export HTTP_PORT CONTROL
exec_code=0
# /proc has no folder for sound on a machine without a sound driver, and none can be made in it. So /proc becomes a folder of links
# to the real one, beside which there is room.
unshare --mount --propagation private sh -eu -c '
    mount --bind "$FM_WORK/snd" /dev/snd
    mount --rbind /proc "$FM_WORK/realproc"
    mount -t tmpfs -o mode=755 tmpfs "$FM_WORK/newproc"
    for e in "$FM_WORK"/realproc/*; do n=${e##*/}; case "$n" in asound|[0-9]*) ;; *) ln -s "$e" "$FM_WORK/newproc/$n" ;; esac; done
    mkdir "$FM_WORK/newproc/asound"
    mount --rbind "$FM_WORK/newproc" /proc
    exec python3 -B tools/e2e/ptz_keys.py surface "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$CONTROL"' || exec_code=$?
exit "$exec_code"
