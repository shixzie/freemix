# Sourced first: runs the calling script again inside a Debian forky root, for desktop parts that are newer than
# this Debian, or with ROOT_SUITE=noble inside Ubuntu 24.04, for older ones. tools/ci/peers.sh makes that root, with the packages. The script sees the same paths inside.
. tools/e2e/present.sh
if [ -z "${FM_INSIDE:-}" ]; then
    ROOT_SUITE=${ROOT_SUITE:-forky}; ROOT=/var/tmp/fm-$ROOT_SUITE
    trust_folder "$ROOT"
    if [ ! -e "$ROOT/ready" ]; then
        lacks_peer "root-$ROOT_SUITE" "$ROOT"
    fi
    export FM_INSIDE=1 FM_ROOT="$ROOT" FM_SCRIPT="$0"
    exec unshare --mount --pid --fork --kill-child sh -euc '
        for d in "$FM_BIN" "$FM_WORK" "$PWD"; do mkdir -p "$FM_ROOT$d"; mount --bind "$d" "$FM_ROOT$d"; done
        mount --rbind /dev "$FM_ROOT/dev"; mount -t proc proc "$FM_ROOT/proc"; mount -t tmpfs tmpfs "$FM_ROOT/tmp"
        cp /etc/resolv.conf "$FM_ROOT/etc/resolv.conf"
        exec chroot "$FM_ROOT" /bin/sh -c "cd \"\$1\" && exec sh \"\$2\"" sh "$PWD" "$FM_SCRIPT"'
fi
