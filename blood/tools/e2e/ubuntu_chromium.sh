#!/bin/sh
# Ubuntu's Chromium is a snap, and a snap needs a booted system: this boots Ubuntu 24.04 from its cloud image, installs
# `chromium-browser` as a person would, and asks `freemix-cli doctor`. It must name the snap and what to install in its
# place; with that installed, beside the snap, a page must show. FreeMix never starts the snap: snap refuses the closed
# environment and any user that systemd did not log in.
# Needs freemix-cli in $FM_BIN, root and /dev/kvm. It installs only inside that system. About six minutes. FM_IMAGE names an image already here.
# With FM_NETWORK=1 it fetches Ubuntu from cloud-images.ubuntu.com, and inside it packages from Ubuntu, the snap from snapcraft.io and Chrome from dl.google.com. Without it, nothing.
. tools/e2e/lib.sh
need_x86 "this machine's programs run in an x86-64 guest"
need_binary freemix-cli
want_root "to boot a system of its own"
[ -w /dev/kvm ] || { echo "NEEDS /dev/kvm, to boot Ubuntu"; exit 77; }
umask 022
asks_network "Ubuntu's own image, and Chromium inside it"
command -v qemu-system-x86_64 >/dev/null && command -v qemu-img >/dev/null || lacks_packages qemu-system-x86 qemu-utils
need curl python3 qemu-system-x86_64 qemu-img
IMAGE="${FM_IMAGE:-$FM_WORK/noble.img}"
[ -s "$IMAGE" ] || curl -fsS https://cloud-images.ubuntu.com/noble/current/noble-server-cloudimg-amd64.img -o "$IMAGE" || fail "cannot fetch the image of Ubuntu"
qemu-img create -q -f qcow2 -b "$(realpath "$IMAGE")" -F qcow2 "$FM_WORK/disk" 20G
SHARE="$FM_WORK/share"
mkdir "$SHARE"
cp "$FM_BIN/freemix-cli" "$SHARE/"
PORT=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
FROM="http://10.0.2.2:$PORT"
echo 'instance-id: freemix' >"$SHARE/meta-data"
: >"$SHARE/vendor-data"
cat >"$SHARE/user-data" <<U
#cloud-config
runcmd:
  - "curl -fsS $FROM/inside.sh -o /root/inside.sh && sh /root/inside.sh $FROM >/dev/ttyS1 2>&1; poweroff"
U
cat >"$SHARE/inside.sh" <<'I'
set -u
export DEBIAN_FRONTEND=noninteractive
curl -fsS "$1/freemix-cli" -o /usr/local/bin/freemix-cli && chmod 755 /usr/local/bin/freemix-cli
useradd --system --create-home --home-dir /var/lib/freemix freemix
look() {
    for who in ubuntu freemix; do
        said=$(cd / && runuser -u "$who" -- env HOME="$(getent passwd "$who" | cut -d: -f6)" freemix-cli doctor --json)
        printf 'SAID %s %s %s\n' "$1" "$who" "$said"
    done
}
apt-get update -qq
apt-get install -y -qq chromium-browser >/tmp/apt 2>&1 || tail -3 /tmp/apt
snap list chromium | sed -n 's/^chromium  */SNAP /p'
look snap
cd /tmp && curl -fsS -O https://dl.google.com/linux/direct/google-chrome-stable_current_amd64.deb
apt-get install -y -qq ./google-chrome-stable_current_amd64.deb >/tmp/apt 2>&1 || tail -3 /tmp/apt
look both
echo END
I
(cd "$SHARE" && exec python3 -m http.server "$PORT" --bind 127.0.0.1 >/dev/null 2>&1) &
trap 'kill %1 2>/dev/null || true' EXIT
timeout --foreground 780 qemu-system-x86_64 -enable-kvm -cpu host -smp 4 -m 4096 -display none -monitor none -no-reboot \
    -serial "file:$FM_WORK/console" -serial "file:$FM_WORK/report" -drive "file=$FM_WORK/disk,if=virtio" -nic user,model=virtio-net-pci \
    -smbios "type=1,serial=ds=nocloud;s=$FROM/" </dev/null || true
tr -d '\r' <"$FM_WORK/report" >"$FM_WORK/said"
grep -q '^END$' "$FM_WORK/said" || { tail -c 1500 "$FM_WORK/console"; cat "$FM_WORK/said"; fail "Ubuntu did not get to the end"; }
grep '^SNAP ' "$FM_WORK/said" || fail "Ubuntu installed no Chromium snap"
python3 - "$FM_WORK/said" <<'P' || fail "doctor on Ubuntu"
import json, sys
seen = {}
for line in open(sys.argv[1]):
    if line.startswith("SAID "):
        _, when, who, said = line.split(" ", 3)
        row = next(c for c in json.loads(said)["checks"] if c["check"] == "web.chromium")
        seen[when, who] = row["finding"]
        print("  %-5s %-8s %-5s %s %s" % (when, who, row["finding"], row["detail"], row["fix"]))
sys.exit(seen != {("snap", "ubuntu"): "snap", ("snap", "freemix"): "snap", ("both", "ubuntu"): "ok", ("both", "freemix"): "ok"})
P
pass "ubuntu_chromium"
