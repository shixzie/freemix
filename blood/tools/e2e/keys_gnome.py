# The operator of a headless GNOME desktop for keys_gnome.sh: a pointer and a keyboard of the
# compositor's own remote desktop service. usage: keys_gnome.py WORK (add | cancel | quiet SECONDS | press CODE...)
# CODE is a Linux key code; the codes are pressed together, in order.
import json, sys, time
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
WIDTH, HEIGHT = 1280, 720
RD, SESSION = "org.gnome.Mutter.RemoteDesktop", "org.gnome.Mutter.RemoteDesktop.Session"

def call(name, path, interface, method, args=None):
    return bus.call_sync(name, path, interface, method, args, None, 0, 10000, None).unpack()

def dialog():
    good, text = call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", GLib.Variant("(s)", (
        "JSON.stringify(global.get_window_actors().map(a => { let w = a.meta_window, r = w.get_frame_rect();"
        "return [w.get_wm_class(), r.x, r.y, r.width, r.height, w.get_title()]; }))",)))
    rows = json.loads(json.loads(text)) if good else []
    return next((w for w in rows if w[0] == "org.gnome.Settings.GlobalShortcutsProvider"), None)

def session():
    path = call(RD, "/org/gnome/Mutter/RemoteDesktop", RD, "CreateSession")[0]
    call(RD, path, SESSION, "Start")
    return path

what = sys.argv[2]
if what == "quiet":
    end = time.time() + float(sys.argv[3])
    while time.time() < end:
        if dialog(): sys.exit("a dialog opened")
        time.sleep(0.1)
elif what == "press":
    path = session(); time.sleep(0.4)
    codes = [int(c) for c in sys.argv[3:]]
    for c in codes: call(RD, path, SESSION, "NotifyKeyboardKeycode", GLib.Variant("(ub)", (c, True))); time.sleep(0.05)
    for c in reversed(codes): call(RD, path, SESSION, "NotifyKeyboardKeycode", GLib.Variant("(ub)", (c, False))); time.sleep(0.05)
    time.sleep(0.3)
else:
    end = time.time() + 30
    while not dialog():
        if time.time() > end: sys.exit("GNOME opened no dialog")
        time.sleep(0.1)
    time.sleep(1)
    _, x, y, w, h, title = dialog(); print("   dialog:", title, w, h)
    path = session()
    for _ in range(4):
        at = (x + 40 if what == "cancel" else x + w - 36, y + 24)
        for d in ((9000.0, 9000.0), (float(at[0] + 1 - WIDTH), float(at[1] + 1 - HEIGHT))):
            call(RD, path, SESSION, "NotifyPointerMotionRelative", GLib.Variant("(dd)", d)); time.sleep(0.15)
        for down in (True, False):
            call(RD, path, SESSION, "NotifyPointerButton", GLib.Variant("(ib)", (0x110, down))); time.sleep(0.05)
        end = time.time() + 2
        while dialog() and time.time() < end: time.sleep(0.1)
        if not dialog(): sys.exit()
    sys.exit("the dialog stays")
