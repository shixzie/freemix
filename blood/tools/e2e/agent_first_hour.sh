#!/bin/sh
# An agent that has the release archive and nothing else: it follows the section "For agents" of INSTALL.md word for
# word. The commands, the entry for an MCP client and the programs are taken from that file and not written here, so this
# fails where the guide is wrong or leaves something out. It runs as an ordinary user, in a network of its own.
# Needs the folder that package_linux.sh made (FM_RELEASE, or beside $FM_BIN), ffmpeg, python3 and root for the user.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe unshare setpriv ip tar
[ "$(id -u)" = 0 ] || fail "this script makes a user and a network of its own; run it as root"
OUT="${FM_RELEASE:-$FM_BIN/../release}"
[ -s "$OUT/freemix-linux.tar.xz" ] || fail "$OUT/freemix-linux.tar.xz is missing: run package_linux.sh first"
WHO=fm-first-hour
id "$WHO" >/dev/null 2>&1 || useradd --system --no-create-home --shell /usr/sbin/nologin "$WHO"
ROOM=$(mktemp -d /tmp/first-hour.XXXXXX)
trap 'pkill -KILL -u "$WHO" 2>/dev/null || true; rm -rf "$ROOM"; userdel "$WHO" 2>/dev/null || true' EXIT
mkdir "$ROOM/home"
cp "$OUT/freemix-linux.tar.xz" tools/e2e/agent_first_hour.py "$ROOM/home/"
chown -R "$WHO" "$ROOM"
chmod 755 "$ROOM"
# shellcheck disable=SC2016
unshare -n sh -c 'ip link set lo up && cd "$2/home" && exec setpriv --reuid "$1" --regid "$(id -g "$1")" --clear-groups --no-new-privs \
    env -i HOME="$2/home" PATH=/usr/bin:/bin LANG=C.UTF-8 python3 -B -u agent_first_hour.py' sh "$WHO" "$ROOM" || fail "agent_first_hour: see above"
pass "agent_first_hour"
