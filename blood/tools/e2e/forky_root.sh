# Sourced first: runs the calling script again inside a Debian forky root, for desktop parts that are newer than
# this Debian, or with ROOT_SUITE=noble inside Ubuntu 24.04, for older ones. The root is kept in /var/tmp for the next run; the script sees the same paths inside.
if [ -z "${FM_INSIDE:-}" ]; then
    ROOT_SUITE=${ROOT_SUITE:-forky}; ROOT=/var/tmp/fm-$ROOT_SUITE
    case $ROOT_SUITE in
    noble) KEYS=ubuntu-keyring; MIRROR=http://archive.ubuntu.com/ubuntu; MORE="--components=main,universe" ;;
    *) KEYS=debian-archive-keyring; MIRROR=http://deb.debian.org/debian; MORE="" ;;
    esac
    if [ ! -e "$ROOT/ready" ]; then
        export DEBIAN_FRONTEND=noninteractive
        { apt-get update -qq && apt-get install -y -qq --no-install-recommends debootstrap $KEYS; } >"$FM_WORK/root.log" 2>&1 || { tail -n 5 "$FM_WORK/root.log" >&2; exit 1; }
        rm -rf "$ROOT"
        # shellcheck disable=SC2086
        debootstrap --variant=minbase --include=ca-certificates $MORE "$ROOT_SUITE" "$ROOT" "$MIRROR" >"$FM_WORK/root.log" 2>&1 || { tail -n 5 "$FM_WORK/root.log" >&2; exit 1; }
        : >"$ROOT/ready"
    fi
    export FM_INSIDE=1 FM_ROOT="$ROOT" FM_SCRIPT="$0"
    exec unshare --mount --pid --fork --kill-child sh -euc '
        for d in "$FM_BIN" "$FM_WORK" "$PWD"; do mkdir -p "$FM_ROOT$d"; mount --bind "$d" "$FM_ROOT$d"; done
        mount --rbind /dev "$FM_ROOT/dev"; mount -t proc proc "$FM_ROOT/proc"; mount -t tmpfs tmpfs "$FM_ROOT/tmp"
        cp /etc/resolv.conf "$FM_ROOT/etc/resolv.conf"
        exec chroot "$FM_ROOT" /bin/sh -c "cd \"\$1\" && exec sh \"\$2\"" sh "$PWD" "$FM_SCRIPT"'
fi
