#!/bin/sh
# Uses the release that package_linux.sh made on other Linux systems, each from its public container
# image: installation, doctor, the three smoke scripts with the installed files, upgrade, removal.
#   debian12 ubuntu24   the .deb, and the archive       fedora   the .rpm
#   arch                the archive                     alpine   the archive, which must refuse in words
#   ubuntu22 rhel9      the archive, on the oldest C libraries that FreeMix promises
#   debian11            a C library that is too old, which must be refused in words
# FM_SYSTEMS="NAME NAME" picks some of them. install_smoke.sh does the same on Debian 13, in more depth.
# Installs only inside those. Needs root.
# With FM_NETWORK=1 it fetches the images from docker.io and registry.fedoraproject.org, and packages from each system's own mirrors and rpmfusion.org. Without it, nothing.
. tools/e2e/lib.sh
OUT="${FM_RELEASE:-$FM_BIN/../release}"
for name in freemix.deb freemix.rpm freemix-linux.tar.xz; do [ -s "$OUT/$name" ] || fail "$OUT/$name is missing: run package_linux.sh first"; done
want_root "for systems of their own"
umask 022
asks_network "other Linux systems and the packages that FreeMix depends on"
command -v systemd-nspawn >/dev/null && command -v rpmbuild >/dev/null || lacks_packages systemd-container rpm
need systemd-nspawn nsenter dpkg-deb rpmbuild python3 sha256sum
GLIBC=$(sed -n 's/^pub const OLDEST_GLIBC: str = "\(.*\)"/\1/p' pkgs/install/release.blood)
[ -n "$GLIBC" ] || fail "pkgs/install/release.blood names no C library"
. tools/e2e/box_lib.sh
MOUNTED=""
DONE=""

# The last system goes, and nothing of this machine with it: never while its /proc is mounted.
drop() {
    end_box
    [ -n "${ROOT:-}" ] || return 0
    for place in $MOUNTED; do umount "$place" || fail "$place stays mounted"; done
    MOUNTED=""
    rm -rf --one-file-system "$ROOT"
}

# pull IMAGE: a fresh system in ROOT, with the network, for its own package manager.
pull() {
    drop
    ROOT="$FM_WORK/$SYSTEM"
    mkdir "$ROOT"
    python3 -B tools/e2e/pull_image.py "$1" "$ROOT" || fail "$SYSTEM: the image $1"
    mount -t proc proc "$ROOT/proc"
    MOUNTED="$ROOT/proc"
    [ -c "$ROOT/dev/null" ] || { mknod -m 666 "$ROOT/dev/null" c 1 3; mknod -m 666 "$ROOT/dev/urandom" c 1 9; mknod -m 666 "$ROOT/dev/random" c 1 8; }
    rm -f "$ROOT/etc/resolv.conf"
    cat /etc/resolv.conf >"$ROOT/etc/resolv.conf"
}
inside() { chroot "$ROOT" /usr/bin/env -i PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C.UTF-8 DEBIAN_FRONTEND=noninteractive "$@"; }
quietly() { "$@" >"$FM_WORK/quiet" 2>&1 || { tail -20 "$FM_WORK/quiet"; fail "$SYSTEM: $*"; }; }
unpack() { mkdir -p "$1"; tar -xJf "$OUT/freemix-linux.tar.xz" -C "$1"; }
scripts_in() {
    mkdir -p "$ROOT/srv/check/tools"
    cp -R tools/e2e "$ROOT/srv/check/tools/"
    cp -R locale "$ROOT/srv/check/"
}
boot() {
    umount "$ROOT/proc"
    MOUNTED=""
    boot_box "$ROOT"
}

# finding FILE CHECK: the stable word that doctor gave for a check.
finding() { python3 -c 'import json,sys; print(" ".join(c["finding"] for c in json.load(open(sys.argv[1]))["checks"] if c["check"] == sys.argv[2]) or "-")' "$1" "$2"; }
no_faults() {
    python3 - "$1" <<'P' || fail "$SYSTEM: doctor finds faults"
import json, sys
d = json.load(open(sys.argv[1]))
for c in d["checks"]:
    if c["state"] != "ok": print("  %s %s: %s" % (c["state"], c["check"], c["detail"]))
sys.exit(0 if d["ok"] and len(d["checks"]) > 20 else 1)
P
}

# used BIN STATE: what every installation has to do once its service runs. BIN is the folder of the programs.
used() {
    TOKENS="$ROOT$2/tokens"
    wait_ready
    [ "$(http dev-token)" = 401 ] || fail "$SYSTEM: the development token opens an installed daemon"
    box "$1/freemix-cli" doctor --json --files --state-dir "$2" >"$FM_WORK/doctor" || { cat "$FM_WORK/doctor"; fail "$SYSTEM: doctor"; }
    no_faults "$FM_WORK/doctor"
    [ "$(finding "$FM_WORK/doctor" daemon.running)" = ok ] || fail "$SYSTEM: doctor does not see the running daemon"
    pass "$SYSTEM: the service runs, and doctor finds no fault: $(python3 -c 'import json,sys; print(", ".join(c["detail"] for c in json.load(open(sys.argv[1]))["checks"] if c["check"] in ("media.ffmpeg","system.kernel")))' "$FM_WORK/doctor")"
    for script in daemon_smoke agent_smoke mcp_smoke; do
        box sh -c "rm -rf /tmp/$script && mkdir /tmp/$script && cd /srv/check && FM_BIN=$1 FM_WORK=/tmp/$script sh tools/e2e/$script.sh" >"$FM_WORK/$script" 2>&1 || { tail -20 "$FM_WORK/$script"; fail "$SYSTEM: $script.sh with the installed files"; }
    done
    pass "$SYSTEM: daemon_smoke, agent_smoke and mcp_smoke pass with the installed files"
}
# After an upgrade under a running daemon: doctor says so, in words too, and a restart ends it.
upgraded() {
    [ "$(box systemctl show -p MainPID --value freemix)" = "$3" ] && [ "$(http viewer)" = 200 ] || fail "$SYSTEM: the upgrade touched the running show"
    box "$1/freemix-cli" doctor --json --state-dir "$2" >"$FM_WORK/doctor" || true
    [ "$(finding "$FM_WORK/doctor" daemon.running)" = stale ] || { cat "$FM_WORK/doctor"; fail "$SYSTEM: doctor does not see that the running daemon is older"; }
    keys=$(sha256sum <"$TOKENS")
    box systemctl restart freemix
    wait_ready
    [ "$(sha256sum <"$TOKENS")" = "$keys" ] || fail "$SYSTEM: the upgrade changed the tokens"
    box "$1/freemix-cli" doctor --json --state-dir "$2" >"$FM_WORK/doctor" || true
    [ "$(finding "$FM_WORK/doctor" daemon.running)" = ok ] || fail "$SYSTEM: doctor after the restart"
    pass "$SYSTEM: the upgrade leaves the running show alone and says so; a restart changes over"
}

deb_system() {
    pull "$1"
    printf '#!/bin/sh\nexit 101\n' >"$ROOT/usr/sbin/policy-rc.d"
    chmod 755 "$ROOT/usr/sbin/policy-rc.d"
    cp "$OUT/freemix.deb" "$ROOT/root/new.deb"
    dpkg-deb --root-owner-group -R "$OUT/freemix.deb" "$FM_WORK/old"
    sed -i 's/^Version: .*/Version: 0.0.9/' "$FM_WORK/old/DEBIAN/control"
    dpkg-deb --root-owner-group -Zgzip -z1 --build "$FM_WORK/old" "$ROOT/root/old.deb" >/dev/null
    rm -rf "$FM_WORK/old"
    quietly inside apt-get update -qq
    quietly inside apt-get install -y -qq --no-install-recommends /root/old.deb systemd systemd-sysv dbus python3 curl procps
    scripts_in
    boot
    box systemctl enable --now freemix >/dev/null 2>&1 || { box journalctl -u freemix --no-pager | tail; fail "$SYSTEM: the service"; }
    used /usr/bin /var/lib/freemix
    main=$(box systemctl show -p MainPID --value freemix)
    box dpkg -i /root/new.deb >"$FM_WORK/upgrade" 2>&1 || { cat "$FM_WORK/upgrade"; fail "$SYSTEM: the upgrade"; }
    grep -q 'old programs until you restart' "$FM_WORK/upgrade" || fail "$SYSTEM: the upgrade does not say that the old programs run on"
    upgraded /usr/bin /var/lib/freemix "$main"
    box dpkg -r freemix >/dev/null 2>&1 || fail "$SYSTEM: removal"
    [ -z "$(box pgrep -x freemixd || true)" ] && [ ! -e "$ROOT/usr/bin/freemixd" ] && [ -s "$TOKENS" ] || fail "$SYSTEM: removal leaves the daemon or takes the state"
    box dpkg --purge freemix >/dev/null 2>&1 || fail "$SYSTEM: purge"
    [ ! -e "$ROOT/var/lib/freemix" ] && [ ! -e "$ROOT/etc/default/freemix" ] && ! box getent passwd freemix >/dev/null || fail "$SYSTEM: purge leaves something"
    pass "$SYSTEM: removal keeps the state and purge deletes it"
    archive_service
}

rpm_system() {
    pull "$1"
    # An older release of the same package: the same files with another number.
    cp -a "$OUT/usr" "$FM_WORK/oldtree"
    sed -i '1s/^# FreeMix [0-9.]*/# FreeMix 0.0.9/' "$FM_WORK/oldtree/share/freemix/manifest.tsv"
    echo old >"$FM_WORK/oldtree/share/freemix/gone-later"
    python3 -B tools/package/package.py rpm "$FM_WORK/oldtree" "$ROOT/root/old.rpm"
    rm -rf "$FM_WORK/oldtree"
    cp "$OUT/freemix.rpm" "$ROOT/root/new.rpm"
    quietly inside dnf install -y -q --setopt=install_weak_deps=False systemd python3 curl procps-ng util-linux diffutils /root/old.rpm
    inside freemix-cli doctor --json >"$FM_WORK/doctor" || true
    [ "$(finding "$FM_WORK/doctor" media.encoder.libx264)" = lacks ] || { cat "$FM_WORK/doctor"; fail "$SYSTEM: doctor does not see that ffmpeg-free lacks x264"; }
    pass "$SYSTEM: dnf installs the package; doctor says that Fedora's own ffmpeg-free lacks x264"
    quietly inside dnf install -y -q "https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(inside rpm -E %fedora).noarch.rpm"
    quietly inside dnf swap -y -q --setopt=install_weak_deps=False --allowerasing ffmpeg-free ffmpeg
    [ -z "$(inside rpm -V freemix)" ] || fail "$SYSTEM: rpm finds changed files"
    scripts_in
    boot
    [ "$(box systemctl is-enabled freemix || true)" = disabled ] || fail "$SYSTEM: the service is on without being asked"
    box systemctl enable --now freemix >/dev/null 2>&1 || { box journalctl -u freemix --no-pager | tail; fail "$SYSTEM: the service"; }
    box sed -i 's/^#FREEMIX_SHOW.*/# my own line/' /etc/sysconfig/freemix
    TOKENS="$ROOT/var/lib/freemix/tokens"
    wait_ready
    main=$(box systemctl show -p MainPID --value freemix)
    box rpm -U /root/new.rpm >"$FM_WORK/upgrade" 2>&1 || { cat "$FM_WORK/upgrade"; fail "$SYSTEM: the upgrade"; }
    grep -q 'old programs until you restart' "$FM_WORK/upgrade" || { cat "$FM_WORK/upgrade"; fail "$SYSTEM: the upgrade does not say that the old programs run on"; }
    [ ! -e "$ROOT/usr/share/freemix/gone-later" ] && grep -q '# my own line' "$ROOT/etc/sysconfig/freemix" || fail "$SYSTEM: old files or the options"
    upgraded /usr/bin /var/lib/freemix "$main"
    used /usr/bin /var/lib/freemix
    box rpm -e freemix >"$FM_WORK/removal" 2>&1 || { cat "$FM_WORK/removal"; fail "$SYSTEM: removal"; }
    [ -z "$(box pgrep -x freemixd || true)" ] && [ ! -e "$ROOT/usr/bin/freemixd" ] && [ ! -e "$ROOT/usr/share/freemix" ] && [ ! -e "$ROOT/usr/lib/freemix" ] && [ -s "$TOKENS" ] || fail "$SYSTEM: removal leaves files or takes the state"
    grep -q '/var/lib/freemix; delete it' "$FM_WORK/removal" || fail "$SYSTEM: removal does not say what stays"
    pass "$SYSTEM: removal stops the daemon, keeps the state and says where it is"
}

# The archive at /opt/freemix with its own unit, as INSTALL.md tells. The system runs already.
archive_service() {
    unpack "$ROOT/opt"
    box useradd --system --user-group --home-dir /var/lib/freemix --no-create-home --shell /usr/sbin/nologin freemix
    box sh -c 'getent group render >/dev/null || groupadd --system render'
    box systemctl enable --now /opt/freemix/lib/systemd/system/freemix.service >/dev/null 2>&1 || { box journalctl -u freemix --no-pager | tail; fail "$SYSTEM: the archive's service"; }
    used /opt/freemix/bin /var/lib/freemix
    main=$(box systemctl show -p MainPID --value freemix)
    unpack "$ROOT/opt/new"
    box sh -c 'mv /opt/freemix /opt/freemix.old && mv /opt/new/freemix /opt/freemix && rm -r /opt/freemix.old /opt/new && systemctl daemon-reload'
    upgraded /opt/freemix/bin /var/lib/freemix "$main"
    box systemctl disable --now freemix >/dev/null 2>&1
    box rm -r /opt/freemix /var/lib/freemix
    [ -z "$(box pgrep -x freemixd || true)" ] || fail "$SYSTEM: the archive's daemon runs on"
    pass "$SYSTEM: the archive installs, upgrades and goes away as INSTALL.md tells"
}

arch_system() {
    pull docker.io/library/archlinux:latest
    quietly inside pacman-key --init
    quietly inside pacman-key --populate archlinux
    # The image cannot use the sandbox of pacman's downloads here.
    quietly inside pacman -Syu --noconfirm --needed --disable-sandbox ffmpeg python curl procps-ng tzdata diffutils
    scripts_in
    boot
    archive_service
}

# oldest IMAGE UPDATE INSTALL: programs, a new show, doctor, and a daemon with simulated media, on an old C library.
oldest() {
    pull "$1"
    quietly inside sh -c "$2"
    unpack "$ROOT/opt"
    libc=$(inside sh -c 'ldd --version | head -1 | grep -oE "[0-9.]+$"')
    [ "$SYSTEM" != rhel9 ] || [ "$libc" = "$GLIBC" ] || fail "$SYSTEM has glibc $libc and proves nothing for $GLIBC"
    count=0
    for program in "$ROOT"/opt/freemix/bin/*; do
        name=${program##*/}
        [ "$(inside "/opt/freemix/bin/$name" --version | head -1 | cut -d' ' -f1)" = "$name" ] || fail "$SYSTEM: $name does not start on glibc $libc"
        count=$((count + 1))
    done
    [ "$count" -ge 8 ] || fail "$SYSTEM: only $count programs"
    inside /opt/freemix/bin/freemix-cli doctor --json --files >"$FM_WORK/doctor" || true
    [ "$(finding "$FM_WORK/doctor" files)" = ok ] && [ "$(finding "$FM_WORK/doctor" program.freemixd)" = ok ] || { cat "$FM_WORK/doctor"; fail "$SYSTEM: doctor"; }
    [ "$(finding "$FM_WORK/doctor" media.ffmpeg)" = "$3" ] || { cat "$FM_WORK/doctor"; fail "$SYSTEM: doctor says '$(finding "$FM_WORK/doctor" media.ffmpeg)' of FFmpeg, not '$3'"; }
    chroot "$ROOT" /usr/bin/env -i PATH=/usr/bin:/bin HOME=/root /opt/freemix/lib/freemix/start /root/state --sim --listen 127.0.0.1:18870 --control-listen 127.0.0.1:18871 >"$FM_WORK/sim" 2>&1 &
    DAEMON=$!
    n=0
    while :; do
        key=$(sed -n 's/^FREEMIX_VIEWER_TOKEN=//p' "$ROOT/root/state/tokens" 2>/dev/null || true)
        code=$(printf 'header = "Authorization: Bearer %s"\n' "$key" | curl -s -K - -o /dev/null -w '%{http_code}' http://127.0.0.1:18870/api/status || true)
        [ "$code" != 200 ] || break
        n=$((n + 1))
        [ "$n" -lt 100 ] || { tail "$FM_WORK/sim"; fail "$SYSTEM: the daemon does not answer"; }
        sleep 0.2
    done
    kill -TERM "$DAEMON"
    code=0
    wait "$DAEMON" || code=$?
    DAEMON=""
    [ "$code" = 0 ] || { tail "$FM_WORK/sim"; fail "$SYSTEM: the daemon ends with $code"; }
    pass "$SYSTEM: with glibc $libc all $count programs start and a daemon with simulated media answers; doctor says of FFmpeg: $3"
}

# refused IMAGE WORDS: where FreeMix cannot run, `start` says why.
refused() {
    pull "$1"
    unpack "$ROOT/opt"
    if inside /opt/freemix/bin/freemixd --version >"$FM_WORK/refusal" 2>&1; then fail "$SYSTEM: freemixd runs here, so INSTALL.md is wrong"; fi
    code=0
    inside /opt/freemix/lib/freemix/start /root/state >"$FM_WORK/refusal" 2>&1 || code=$?
    [ "$code" = 126 ] && grep -q "$2" "$FM_WORK/refusal" || { cat "$FM_WORK/refusal"; fail "$SYSTEM: start ends with $code"; }
    [ ! -e "$ROOT/root/state" ] || fail "$SYSTEM: start leaves a state folder behind"
    pass "$SYSTEM: FreeMix cannot run here and says: $(sed -n 1p "$FM_WORK/refusal")"
}

ARCH=arch
[ "$(uname -m)" = x86_64 ] || { ARCH=""; echo "NOTE Arch Linux has an image for x86-64 only: left out here"; }
for SYSTEM in ${FM_SYSTEMS:-debian12 ubuntu24 fedora $ARCH alpine ubuntu22 rhel9 debian11}; do
    case "$SYSTEM" in
        debian12) deb_system docker.io/library/debian:bookworm ;;
        ubuntu24) deb_system docker.io/library/ubuntu:24.04 ;;
        fedora) rpm_system registry.fedoraproject.org/fedora:43 ;;
        arch) arch_system ;;
        alpine) refused docker.io/library/alpine:latest 'musl' ;;
        ubuntu22) oldest docker.io/library/ubuntu:22.04 'apt-get update -qq && apt-get install -y -qq --no-install-recommends ffmpeg' old ;;
        rhel9) oldest docker.io/library/almalinux:9 true missing ;;
        debian11) refused docker.io/library/debian:bullseye "glibc $GLIBC" ;;
        *) fail "there is no system $SYSTEM in this script" ;;
    esac
    DONE="$DONE $SYSTEM"
done
drop
[ -n "$DONE" ] || fail "no system"
echo "PASS systems_smoke:$DONE"
