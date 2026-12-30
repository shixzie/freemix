#!/bin/sh
# Hostile web pages (IN-013) against the real daemon: what a page can reach, ask for, use up and read.
# It runs in network and mount namespaces of its own. There the addresses a page must not reach exist and answer:
# loopback, a local network's, the link-local one of cloud machines. So does a public one, for the page itself.
# See browser_lib.sh for what it needs. BROWSER_CASES picks some of browser_hostile.py's cases.
# Outside its work folder it changes a folder in /tmp and the user fmbrowser, and puts it back at its end.
if [ "${FM_HOSTILE_ROOM:-}" != 1 ]; then
    # The room has no way out, so everything is installed before it.
    ( . tools/e2e/browser_lib.sh; add_packages iproute2 dbus pipewire pipewire-pulse wireplumber pulseaudio-utils )
    FM_HOSTILE_ROOM=1 exec unshare --net --mount --propagation private sh "$0"
fi
. tools/e2e/browser_lib.sh
ip link set lo up
for a in 93.184.216.34 10.9.9.9 192.168.7.7 169.254.169.254; do ip addr add "$a/32" dev lo; done
# The ordinary user may answer on port 53 here, and may change what a name means.
echo 0 >/proc/sys/net/ipv4/ip_unprivileged_port_start
echo "127.0.0.1 localhost" >"$ROOM/work/hosts"
echo "nameserver 127.0.0.53
options timeout:1 attempts:1" >"$ROOM/work/resolv.conf"
chown "$USER_NAME" "$ROOM/work/hosts"
mount --bind "$ROOM/work/hosts" /etc/hosts
mount --bind "$ROOM/work/resolv.conf" "$(readlink -f /etc/resolv.conf)" 2>/dev/null || mount --bind "$ROOM/work/resolv.conf" /etc/resolv.conf
in_room browser_hostile.py
