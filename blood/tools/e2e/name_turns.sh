#!/bin/sh
# The name of a stream's server leads to a good address, then to this computer, then back; to a dead address before the
# good one; and to a name server that never answers. The daemon must follow the good ones and call nobody else.
# The names are in private copies of /etc/hosts and its neighbours: FM_E2E_SUDO_MOUNT=1, see own_mount.sh. Nothing can be
# judged without them. Needs freemixd and freemix-cli, and a network address beside 127.0.0.1.
. tools/e2e/lib.sh
. tools/e2e/own_mount.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
if [ -z "${OWN_MOUNT_FIRST:-}" ]; then
    for file in hosts resolv.conf nsswitch.conf gai.conf; do
        [ -e "/etc/$file" ] || lacks "/etc/$file"
        : > "$FM_WORK/$file"
    done
    echo 'hosts: files dns' > "$FM_WORK/nsswitch.conf"
    # 192.0.2.0/24 belongs to nobody. An answer from there is put first.
    printf 'precedence ::ffff:192.0.2.0/120 100\nprecedence ::ffff:0:0/96 10\n' > "$FM_WORK/gai.conf"
    printf 'nameserver 192.0.2.1\noptions timeout:30 attempts:3\n' > "$FM_WORK/resolv.conf"
fi
own_mount bind "$FM_WORK/hosts" /etc/hosts bind "$FM_WORK/resolv.conf" /etc/resolv.conf bind "$FM_WORK/nsswitch.conf" /etc/nsswitch.conf \
    bind "$FM_WORK/gai.conf" /etc/gai.conf -- tools/e2e/name_turns.sh
[ -n "$OWN_MOUNT" ] || lacks "private copies of /etc/hosts and its neighbours: $OWN_MOUNT_WHY"
code=0
python3 -B -u tools/e2e/name_turns.py || code=$?
[ "$code" != 77 ] || exit 77
[ "$code" = 0 ] || fail "name_turns: see above"
pass "name_turns"
