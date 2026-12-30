#!/bin/sh
# IN-028: --ptz-uvc of the real daemon with this machine's own uvcvideo driver. The camera is software with motors
# (uvc_usbip.py), plugged into the kernel's virtual USB host controller, so it runs on any processor whose kernel has the two
# modules. It judges by the motors' true places, not by what the daemon says. Needs root. No real camera takes part.
# Outside its work folder it changes the kernel's modules (vhci_hcd, uvcvideo), and puts it back at its end.
. tools/e2e/lib.sh
need_binary freemixd; need_binary freemix-cli
need python3 cc modprobe
[ "$(id -u)" = 0 ] || lacks "root: it loads kernel modules and plugs in a camera"
for m in vhci_hcd uvcvideo; do borrow_module $m || lacks "the kernel module $m: $(echo "$MODULE_SAID" | tail -1)"; done
[ -e /sys/devices/platform/vhci_hcd.0/attach ] || lacks "a virtual USB host controller"
echo "VERSIONS kernel $(uname -r) $(uname -m)"
# The kernel calls this controller vhci_hcd.0. --ptz-uvc takes no bus name with an underscore, because the device bridge writes
# one for characters it replaces. Hosts with real sockets have none, so the daemon gets this one name with a hyphen. Nothing else
# between the daemon and the driver is touched.
cat >"$FM_WORK/bus.c" <<'X'
#include <stdarg.h>
#include <sys/syscall.h>
#include <unistd.h>
int ioctl(int fd, unsigned long request, ...) {
    va_list rest; va_start(rest, request); char *body = va_arg(rest, char *); va_end(rest);
    int got = (int)syscall(SYS_ioctl, fd, request, body);
    if (got == 0 && (unsigned int)request == 0x80685600u) for (int i = 48; i < 80; i++) if (body[i] == '_') body[i] = '-';
    return got;
}
X
cc -shared -fPIC -O1 -o "$FM_WORK/bus.so" "$FM_WORK/bus.c" || fail "the bus name shim"
pick_ports
exec_code=0
python3 -B tools/e2e/uvc_ptz.py "$FM_BIN" "$FM_WORK" "$HTTP_PORT" "$CONTROL" || exec_code=$?
exit "$exec_code"
