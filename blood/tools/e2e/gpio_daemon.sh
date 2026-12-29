#!/bin/sh
# RC-006: the lamps of `freemix-desktop gpio` on a running show (Linux). The chip is the kernel's own gpio-sim, so the
# /dev/gpiochip node, its ioctls and the exclusive lines are the kernel's, and the level of each line is read from /sys.
# No pin and no lamp of a real device is behind it.
# Judged: 20 cuts, each with every lamp right within 100 ms of the command; right again within 2 s after the chip was away,
# after the daemon was killed and after the helper was started late; dark within 2 s without a daemon; and a wrong label or a
# bank that somebody else holds, which leave every lamp as it was.
# Not judged: a lamp that is right and then flickers, and what a line does when the helper lets it go (gpio-sim puts it low).
# Making the chip needs root. As another user, FM_E2E_SUDO_GPIO=1 lets this script ask `sudo -n` for that and nothing else, and
# then the daemon and the helper do not run as root. If root runs the script they do. The module gpio-sim stays loaded, the
# chip goes away with the script.
. tools/e2e/lib.sh
need_binary freemixd
need_binary freemix-desktop
need python3
[ "$(uname -s)" = Linux ] || lacks "Linux"
if [ "$(id -u)" = 0 ]; then AS_ROOT=""
elif [ "${FM_E2E_SUDO_GPIO:-}" = 1 ] && sudo -n true 2>/dev/null; then AS_ROOT="sudo -n"
else lacks "root, or FM_E2E_SUDO_GPIO=1 and sudo -n: it makes a simulated GPIO chip"; fi
$AS_ROOT modprobe gpio-sim 2>"$FM_WORK/modprobe" || lacks "the kernel module gpio-sim: $(tail -1 "$FM_WORK/modprobe")"
[ -d /sys/kernel/config/gpio-sim ] || lacks "configfs on /sys/kernel/config"
pick_ports
make_tokens
export AS_ROOT HTTP_PORT CONTROL VIEWER OPERATOR ADMIN
exec python3 -I tools/e2e/gpio_daemon.py
