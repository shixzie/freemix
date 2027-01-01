#!/bin/sh
# VJ-001, 002. Installs the .deb that package_linux.sh made, with the libraries for visual effects that it recommends, into a
# fresh Debian that runs its own systemd. The packaged service must record a Program with an FFGL plug-in and an ISF shader,
# drawn by the packaged helper on the processor: this system has no graphics card. Then the same without the group that the
# unit names, and without the helper, which must both show.
# Installs only inside that system. Needs root and a C compiler for the plug-in.
# With FM_NETWORK=1 it fetches a Debian system and the packages that FreeMix recommends for visual effects, from deb.debian.org. Without it, nothing.
# After a failure the whole system, about 700 MB, stays in FM_WORK/box for a look; clear it afterwards.
. tools/e2e/lib.sh
OUT="${FM_RELEASE:-$FM_BIN/../release}"
[ -s "$OUT/freemix.deb" ] || fail "run package_linux.sh first"
[ "$(id -u)" = 0 ] || lacks "root"
umask 022
asks_network "a fresh Debian and the packages that FreeMix recommends for visual effects"
# Both work from a private folder in PATH as well, so the programs count and not the packages.
command -v debootstrap >/dev/null && command -v systemd-nspawn >/dev/null || lacks_packages debootstrap systemd-container
need nsenter findmnt dpkg-deb python3 cc ffmpeg ffprobe
grep -qw landlock /sys/kernel/security/lsm 2>/dev/null || lacks "a kernel with Landlock switched on, for the confinement of visual effects"
ROOT="$FM_WORK/box"
BASE="$ROOT"
. tools/e2e/box_lib.sh
STATE="$ROOT/var/lib/freemix"
TOKENS="$STATE/tokens"

debootstrap --variant=minbase --include=systemd,systemd-sysv,dbus,ca-certificates trixie "$ROOT" http://deb.debian.org/debian >"$FM_WORK/base.log" 2>&1 || { tail -5 "$FM_WORK/base.log"; fail "debootstrap"; }
printf '#!/bin/sh\nexit 101\n' >"$ROOT/usr/sbin/policy-rc.d"
chmod 755 "$ROOT/usr/sbin/policy-rc.d"
mount -t proc proc "$ROOT/proc"
cp "$OUT/freemix.deb" "$ROOT/root/new.deb"
inside() { chroot "$ROOT" /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C.UTF-8 DEBIAN_FRONTEND=noninteractive "$@"; }
# What apt would install by itself, without the web browser and the reader of slides, which have no part in this.
libraries=$(dpkg-deb -f "$OUT/freemix.deb" Recommends | tr -d ' ' | tr ',' '\n' | grep -vx -e chromium -e poppler-utils | tr '\n' ' ')
for name in libegl1 'libglew2.2|libglew2.3'; do case " $libraries" in *" $name "*) ;; *) fail "the package does not recommend $name" ;; esac; done
# This fixture boots trixie, where apt selects the first alternative.
libraries=$(printf '%s' "$libraries" | sed 's/libglew2[.]2|libglew2[.]3/libglew2.2/g')
inside apt-get update -qq >/dev/null 2>&1 || fail "apt-get update"
# shellcheck disable=SC2086
inside apt-get install -y -qq --no-install-recommends /root/new.deb $libraries curl procps >"$FM_WORK/apt" 2>&1 || { tail -20 "$FM_WORK/apt"; fail "apt install"; }
umount "$ROOT/proc"
[ -x "$ROOT/usr/bin/freemix-fx-host" ] || fail "the package has no helper for visual effects"
pass "the package has the effects helper, and recommends what it needs: $libraries"

# `box` enters the system from outside and escapes the call filter of systemd-nspawn. What the box's own systemd starts does not.
within() { box systemd-run --quiet --pipe --wait --collect "$@"; }
boot_box "$ROOT"
answer=$(within /usr/bin/freemix-fx-host --libraries | grep '^landlock ') || fail "the helper does not say whether it finds Landlock"
echo "NOTE the helper inside systemd-nspawn as it comes: $answer"
if [ "$answer" = 'landlock missing' ]; then
    # The kernel has it, so systemd-nspawn's own call filter refuses it. These three calls only take rights away: letting
    # them through opens this box a little and the helper not at all.
    end_box
    BOX_OPTIONS="--system-call-filter=landlock_create_ruleset --system-call-filter=landlock_add_rule --system-call-filter=landlock_restrict_self"
    echo "NOTE started again with $BOX_OPTIONS"
    boot_box "$ROOT"
fi
within /usr/bin/freemix-fx-host --libraries >"$FM_WORK/libraries" || fail "the helper does not say what it finds"
printf 'libEGL.so.1 ok\nlibGLEW.so.2.2 ok\nlandlock ok\n' | cmp - "$FM_WORK/libraries" || { cat "$FM_WORK/libraries"; fail "the helper lacks something in the installed system"; }

python3 -B tools/e2e/install_effects.py show "$ROOT" || fail "the show"
options() { # NAME of the recording
    printf 'FREEMIX_OPTIONS="--native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 --visual-plugins /var/lib/freemix/visuals.json --record-program /var/lib/freemix/%s.mkv --record-codec ffv1 --record-on-start"\n' "$1" >"$ROOT/etc/default/freemix"
}
journal() { box journalctl -u freemix --no-pager; }
start() { box systemctl start freemix || { journal | tail; fail "the service does not start"; }; wait_ready; }
stop() {
    box systemctl stop freemix
    [ "$(box systemctl show -p Result --value freemix)" = success ] || { journal | tail; fail "the stop"; }
}
# row CHECK FINDING: what doctor says, asked with the rights of the service's user.
row() {
    box setpriv --reuid freemix --regid freemix --clear-groups freemix-cli doctor --json --state-dir /var/lib/freemix >"$FM_WORK/doctor" || true
    found=$(python3 -c 'import json,sys; print(" ".join(c["finding"] for c in json.load(open(sys.argv[1]))["checks"] if c["check"] == sys.argv[2]) or "-")' "$FM_WORK/doctor" "$1")
    [ "$found" = "$2" ] || { cat "$FM_WORK/doctor"; fail "doctor says '$found' of $1, not '$2'"; }
}
for name in program.freemix-fx-host effects.libraries effects.confinement service.groups; do row "$name" ok; done
pass "doctor finds the helper, its libraries, the confinement and the groups of the service"

options effects
start
n=0
while [ "$(box pgrep -c -x freemix-fx-host || true)" != 2 ]; do n=$((n + 1)); [ "$n" -lt 150 ] || { journal | tail -20; fail "the two helpers do not run"; }; sleep 0.2; done
# A helper that dies starts again by itself, with another PID, and its effect is off Program for a while.
before=$(box pgrep -x freemix-fx-host | sort | tr '\n' ' ')
sleep 12
after=$(box pgrep -x freemix-fx-host | sort | tr '\n' ' ')
[ "$before" = "$after" ] || { journal | tail -20; fail "a helper ended and started again: $before, then $after"; }
render=$(box getent group render | cut -d: -f3)
for pid in $(box pgrep -x freemix-fx-host); do
    box cat "/proc/$pid/status" >"$FM_WORK/status"
    # Without Landlock the helper ends by itself. The call filter and the user can be seen from here.
    grep -q '^Seccomp:.2' "$FM_WORK/status" && grep -q '^NoNewPrivs:.1' "$FM_WORK/status" && grep -q '^CapEff:.0000000000000000' "$FM_WORK/status" || { cat "$FM_WORK/status"; fail "a helper runs unconfined"; }
    grep '^Groups:' "$FM_WORK/status" | grep -qw "$render" || { cat "$FM_WORK/status"; fail "a helper is not in the group render"; }
    [ "$(box ps -o user= -p "$pid")" = freemix ] || fail "the helper's user"
done
stop
python3 -B tools/e2e/install_effects.py effects "$STATE/effects.mkv" || { journal | tail -20; fail "the effects on Program"; }
pass "the packaged service draws an FFGL plug-in and an ISF shader with confined helpers"

box groupdel render
row service.groups missing
box systemctl start freemix >/dev/null 2>&1 || true
[ "$(box systemctl show -p ExecMainStatus --value freemix)" = 216 ] || { journal | tail; fail "the service starts without the group that its unit names, so the row of doctor is wrong"; }
box systemctl stop freemix || true
box dpkg --force-confold -i /root/new.deb >"$FM_WORK/again" 2>&1 || { cat "$FM_WORK/again"; fail "installing it again"; }
box systemctl reset-failed freemix 2>/dev/null || true
row service.groups ok
pass "without the group render the service does not start and doctor says why; the package makes the group"

mv "$ROOT/usr/bin/freemix-fx-host" "$ROOT/root/kept"
row program.freemix-fx-host missing
options plain
start
sleep 6
stop
journal | grep -q 'visual mirror unavailable, using plain picture' || { journal | tail; fail "nothing says that the effect is missing"; }
python3 -B tools/e2e/install_effects.py plain "$STATE/plain.mkv" || fail "a show without the helper"
pass "without the helper the show goes on with plain pictures"
end_box
if findmnt -rno TARGET | grep -F "$ROOT"; then fail "this is still mounted in the box, so it is not deleted"; fi
rm -rf --one-file-system "$ROOT"
echo "PASS install_effects"
