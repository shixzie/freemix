#!/bin/sh
# Installs the release that package_linux.sh made into fresh Debian systems and uses it there:
# a booted one with its own systemd, for the package, and a plain folder, for the archive.
# Needs root and the network, for debootstrap and the packages that FreeMix depends on.
. tools/e2e/lib.sh
OUT="${FM_RELEASE:-$FM_BIN/../release}"
[ -s "$OUT/freemix.deb" ] && [ -s "$OUT/freemix-linux.tar.xz" ] || fail "run package_linux.sh first"
[ "$(id -u)" = 0 ] || fail "needs root"
umask 022
if ! command -v debootstrap >/dev/null || ! command -v systemd-nspawn >/dev/null; then
    apt-get update -qq >/dev/null 2>&1 || true
    apt-get install -y -qq debootstrap systemd-container >/dev/null 2>&1 || fail "cannot install debootstrap and systemd-container"
fi
need debootstrap systemd-nspawn nsenter dpkg-deb python3
RUNS="${FM_RUNS:-1}"
BASE="$FM_WORK/base"
BOX=""
LEADER=""

end_box() {
    [ -n "$BOX" ] || return 0
    [ -z "$LEADER" ] || kill -s RTMIN+4 "$LEADER" 2>/dev/null || true
    n=0
    while kill -0 "$BOX" 2>/dev/null && [ "$n" -lt 100 ]; do sleep 0.2; n=$((n + 1)); done
    kill -KILL "$BOX" 2>/dev/null || true
    wait "$BOX" 2>/dev/null || true
    BOX=""
    LEADER=""
}
leave() {
    code=$?
    trap - EXIT INT TERM
    end_box
    umount "$BASE/proc" 2>/dev/null || true
    exit "$code"
}
trap leave EXIT

# ---- A Debian of its own, with what the package depends on and nothing of FreeMix.
debootstrap --variant=minbase --include=systemd,systemd-sysv,dbus,libpam-systemd,ca-certificates trixie "$BASE" http://deb.debian.org/debian >"$FM_WORK/debootstrap" 2>&1 || { tail -5 "$FM_WORK/debootstrap"; fail "debootstrap"; }
# Without the services of a running system, as in an image build.
printf '#!/bin/sh\nexit 101\n' >"$BASE/usr/sbin/policy-rc.d"
chmod 755 "$BASE/usr/sbin/policy-rc.d"
mount -t proc proc "$BASE/proc"
cp "$OUT/freemix.deb" "$BASE/root/new.deb"
dpkg-deb --root-owner-group -R "$OUT/freemix.deb" "$FM_WORK/old"
# An older release of the same package: another number, another file, and one that is gone now.
sed -i 's/^Version: .*/Version: 0.0.9/' "$FM_WORK/old/DEBIAN/control"
echo old >"$FM_WORK/old/usr/share/freemix/gone-later"
dpkg-deb --root-owner-group -Zgzip -z1 --build "$FM_WORK/old" "$BASE/root/old.deb" >/dev/null
rm -rf "$FM_WORK/old"
inside() { chroot "$BASE" /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C.UTF-8 DEBIAN_FRONTEND=noninteractive "$@"; }
inside apt-get update -qq >/dev/null 2>&1 || fail "apt-get update"
inside apt-get install -y -qq --no-install-recommends /root/new.deb >"$FM_WORK/apt" 2>&1 || { tail -20 "$FM_WORK/apt"; fail "apt install"; }
inside freemix-cli --version | head -1
inside dpkg -V freemix || fail "dpkg finds changed files"
inside dpkg --purge freemix >/dev/null 2>&1 || fail "purge without systemd"
[ ! -e "$BASE/var/lib/freemix" ] && [ ! -e "$BASE/usr/share/freemix" ] || fail "purge leaves files"
inside apt-get install -y -qq --no-install-recommends python3 curl procps >/dev/null 2>&1 || fail "the tools of the smoke scripts"
umount "$BASE/proc"
pass "apt installs the package with its dependencies into a fresh Debian, and purge takes it away"

# The scripts only, without executables or sources: they must use the installed ones.
mkdir -p "$BASE/srv/check/tools" "$BASE/srv/elsewhere"
cp -R tools/e2e "$BASE/srv/check/tools/"
cp -R locale "$BASE/srv/check/"
# Programs of the same names, where a careless search would find them.
for name in freemixd freemix-desktop freemix-browser freemix-plugin-host; do printf '#!/bin/sh\necho "%s 6.6.6"\n' "$name" >"$BASE/srv/elsewhere/$name"; done
mkdir "$BASE/srv/elsewhere/locale"
chmod 755 "$BASE"/srv/elsewhere/freemix*

run_once() {
    ROOT="$FM_WORK/run$1"
    cp -a "$BASE" "$ROOT"
    SYSTEMD_NSPAWN_UNIFIED_HIERARCHY=1 systemd-nspawn -q --register=no --keep-unit --private-network -D "$ROOT" --boot >"$FM_WORK/boot$1" 2>&1 &
    BOX=$!
    n=0
    while :; do
        LEADER=$(pgrep -P "$BOX" -x systemd | head -1 || true)
        if [ -n "$LEADER" ]; then
            case "$(box systemctl is-system-running 2>/dev/null || true)" in running | degraded) break ;; esac
        fi
        n=$((n + 1))
        [ "$n" -lt 150 ] || { tail "$FM_WORK/boot$1"; fail "the system does not boot"; }
        sleep 0.4
    done

    box dpkg -i /root/old.deb >/dev/null 2>&1 || fail "installing the older release"
    [ "$(box systemctl is-enabled freemix || true)" = disabled ] || fail "the service is on without being asked"
    box systemctl enable --now freemix >/dev/null 2>&1 || { box journalctl -u freemix --no-pager | tail; fail "systemctl enable --now"; }
    TOKENS="$ROOT/var/lib/freemix/tokens"
    wait_ready
    pass "run $1: systemd $(box systemctl --version | head -1 | cut -d' ' -f2) starts the daemon under its unit"
    [ "$(stat -c %a:%s "$TOKENS")" = 600:$(wc -c <"$TOKENS") ] && [ "$(stat -c %a "$ROOT/var/lib/freemix")" = 700 ] || fail "the state is readable by others"
    [ "$(http dev-token)" = 401 ] || fail "the development token opens an installed daemon"
    main=$(box systemctl show -p MainPID --value freemix)
    box cat "/proc/$main/status" >"$FM_WORK/status"
    grep -q '^NoNewPrivs:.1' "$FM_WORK/status" && grep -q '^CapEff:.0000000000000000' "$FM_WORK/status" && grep -q '^CapBnd:.0000000000000000' "$FM_WORK/status" || fail "the unit's limits"
    [ "$(box ps -o user= -p "$main")" = freemix ] || fail "the daemon's user"
    pass "run $1: it runs as its own user without privileges, with tokens of its own"

    cli playlist set all 1:1:150 >/dev/null || fail "a change over the control link"
    box sed -i 's/^#FREEMIX_SHOW.*/# my own line/' /etc/default/freemix
    before=$(project)
    keys=$(sha256sum <"$TOKENS")
    case "$before" in *'"duration_frames": 150'*) ;; *) fail "the change is not in the show" ;; esac
    box dpkg --force-confold -i /root/new.deb >"$FM_WORK/upgrade" 2>&1 || { cat "$FM_WORK/upgrade"; fail "the upgrade"; }
    grep -q 'still release 0.0.9' "$FM_WORK/upgrade" || fail "the upgrade does not say that the old daemon runs on"
    [ "$(box systemctl show -p MainPID --value freemix)" = "$main" ] && [ "$(http viewer)" = 200 ] || fail "the upgrade touched the running show"
    [ ! -e "$ROOT/usr/share/freemix/gone-later" ] && grep -q '# my own line' "$ROOT/etc/default/freemix" || fail "old files or the options"
    box systemctl restart freemix
    wait_ready
    [ "$(project)" = "$before" ] && [ "$(sha256sum <"$TOKENS")" = "$keys" ] || fail "the upgrade lost the show"
    pass "run $1: an upgrade leaves the running show alone and keeps show, tokens and options"

    main=$(box systemctl show -p MainPID --value freemix)
    box kill -KILL "$main"
    n=0
    while [ "$(box systemctl show -p MainPID --value freemix)" = "$main" ] || [ "$(box systemctl is-active freemix || true)" != active ]; do n=$((n + 1)); [ "$n" -lt 100 ] || fail "no restart after a crash"; sleep 0.2; done
    wait_ready
    [ "$(project)" = "$before" ] || fail "the crash lost the show"
    pass "run $1: after a crash systemd starts it again with the same show"

    # The folder with the false programs is the current one and the first in PATH.
    look="cd /srv/elsewhere && PATH=/srv/elsewhere:\$PATH FREEMIX_LOCALE_DIR=locale exec /usr/bin/freemix-cli"
    box systemctl stop freemix
    [ "$(box systemctl show -p Result --value freemix)" = success ] || { box journalctl -u freemix --no-pager | tail; fail "the stop"; }
    box setpriv --reuid freemix --regid freemix --clear-groups sh -c "$look doctor --json --files --state-dir /var/lib/freemix" >"$FM_WORK/doctor" || { cat "$FM_WORK/doctor"; fail "doctor finds faults"; }
    python3 - "$FM_WORK/doctor" <<'P' || { cat "$FM_WORK/doctor"; fail "doctor's answer"; }
import json, sys
d = json.load(open(sys.argv[1]))
by = {c["check"]: c for c in d["checks"]}
want = ["place", "files", "media.ffmpeg", "media.ffprobe", "media.codecs", "data.languages", "data.zones", "state.folder", "port.8870", "port.8871"]
want += ["program." + n for n in ("freemixd", "freemix-desktop", "freemix-browser", "freemix-plugin-host", "freemix-dsp-host", "freemix-capture-node", "freemix-verify")]
bad = [w for w in want if by.get(w, {}).get("state") != "ok"]
sys.exit("not ok: %s" % bad if bad or not d["ok"] or d["failed"] or d["warnings"] else 0)
P
    box sh -c "$look --lang ar doctor --state-dir /var/lib/freemix" | grep -q 'هذا التثبيت سليم' || fail "doctor in Arabic, from the installed file"
    pass "run $1: doctor finds everything in order, by the installation's own programs and data"

    mv "$ROOT/usr/bin/freemix-desktop" "$ROOT/root/kept"
    echo x >>"$ROOT/usr/share/freemix/locale/ar.po"
    code=0
    box sh -c "$look doctor --state-dir /nowhere --port 8870" >"$FM_WORK/doctor" || code=$?
    [ "$code" = 1 ] || fail "doctor ends with $code for a broken installation"
    for text in 'freemix-desktop is not in /usr/bin' 'missing or changed: /usr/share/freemix/locale/ar.po' 'no state folder /nowhere'; do grep -q "$text" "$FM_WORK/doctor" || { cat "$FM_WORK/doctor"; fail "doctor misses: $text"; }; done
    mv "$ROOT/root/kept" "$ROOT/usr/bin/freemix-desktop"
    pass "run $1: doctor names a missing helper, a changed file and a missing state folder, and ends with 1"

    for script in daemon_smoke agent_smoke mcp_smoke; do
        box sh -c "mkdir /tmp/$script && cd /srv/check && FM_BIN=/usr/bin FM_WORK=/tmp/$script sh tools/e2e/$script.sh" >"$FM_WORK/$script" 2>&1 || { tail -20 "$FM_WORK/$script"; fail "$script.sh with the installed files"; }
    done
    pass "run $1: daemon_smoke, agent_smoke and mcp_smoke pass with the installed files"

    box bash -c 'source /usr/share/bash-completion/completions/freemix-cli; COMP_LINE="freemix-cli remote 127.0.0.1:8871 rec"; COMP_POINT=${#COMP_LINE}; _freemix_cli; [ "${COMPREPLY[*]}" = record ]' || fail "completion in bash"

    box useradd -m tester
    box systemctl start user@"$(box id -u tester)".service
    user() { box setpriv --reuid tester --regid tester --init-groups env XDG_RUNTIME_DIR="/run/user/$(box id -u tester)" HOME=/home/tester "$@"; }
    box loginctl enable-linger tester
    user systemctl --user start freemix || { user journalctl --user -u freemix --no-pager | tail; fail "the user's service"; }
    TOKENS="$ROOT/home/tester/.local/state/freemix/tokens"
    wait_ready
    user systemctl --user stop freemix
    pass "run $1: the service of a user starts too, with its own state"

    box systemctl start freemix
    TOKENS="$ROOT/var/lib/freemix/tokens"
    wait_ready
    box dpkg -r freemix >/dev/null 2>&1 || fail "removal"
    [ -z "$(box pgrep -x freemixd || true)" ] && [ ! -e "$ROOT/usr/bin/freemixd" ] || fail "removal leaves the daemon"
    grep -q '"duration_frames":150' "$ROOT/var/lib/freemix/show.freemix/project.json" && [ -s "$TOKENS" ] || fail "removal touched the state"
    box dpkg --purge freemix >/dev/null 2>&1 || fail "purge"
    [ ! -e "$ROOT/var/lib/freemix" ] && [ ! -e "$ROOT/etc/default/freemix" ] && ! box getent passwd freemix >/dev/null || fail "purge leaves state, options or the user"
    pass "run $1: removal stops the daemon and keeps the state; purge deletes it"

    # The archive, anywhere, as an ordinary user, without a service.
    mkdir "$ROOT/srv/my programs"
    tar -xJf "$OUT/freemix-linux.tar.xz" -C "$ROOT/srv/my programs"
    user sh -c 'cd / && exec "/srv/my programs/freemix/bin/freemix-cli" doctor --files --json' >"$FM_WORK/doctor" || { cat "$FM_WORK/doctor"; fail "doctor for the archive"; }
    user sh -c 'cd / && exec "/srv/my programs/freemix/lib/freemix/start" /home/tester/show --native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871' >"$FM_WORK/archive" 2>&1 &
    ARCHIVE=$!
    TOKENS="$ROOT/home/tester/show/tokens"
    wait_ready
    box pkill -TERM -x freemixd
    code=0
    wait "$ARCHIVE" || code=$?
    [ "$code" = 0 ] || { tail "$FM_WORK/archive"; fail "the daemon of the archive ends with $code"; }
    pass "run $1: the archive works from a folder with a space in its name, for an ordinary user"
    end_box
    rm -rf "$ROOT"
}

box() { nsenter -t "$LEADER" -m -u -i -n -p -C /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C.UTF-8 "$@"; }
token() { sed -n "s/^FREEMIX_$1_TOKEN=//p" "$TOKENS"; }
# The status of /api/status with a token, or with that of a role. The token goes through stdin.
http() {
    case "$1" in viewer) key=$(token VIEWER) ;; *) key=$1 ;; esac
    printf 'header = "Authorization: Bearer %s"\n' "$key" | box curl -s -K - -o /dev/null -w '%{http_code}' http://127.0.0.1:8870/api/status || true
}
wait_ready() {
    n=0
    while [ ! -s "$TOKENS" ] || [ "$(http viewer)" != 200 ]; do
        n=$((n + 1))
        [ "$n" -lt 150 ] || { box journalctl --no-pager | tail -20; fail "the installed daemon does not answer"; }
        sleep 0.2
    done
}
cli() { box env FREEMIX_CONTROL_TOKEN="$(token ADMIN)" freemix-cli remote 127.0.0.1:8871 "$@"; }
# The show as the daemon has it: the playlist that this script saved, and what is on Program.
project() { cli playlist list --json | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["program"], json.dumps(d["playlist"]["entries"]))'; }

i=1
while [ "$i" -le "$RUNS" ]; do run_once "$i"; i=$((i + 1)); done
echo "PASS install_smoke: $RUNS runs in a row"
