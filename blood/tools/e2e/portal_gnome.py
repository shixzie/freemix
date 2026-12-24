# The operator of a headless GNOME desktop: a pointer device of the compositor's own remote desktop
# service that clicks in the portal's real dialog. Shell.Eval only tells where the windows are.
# usage: portal_gnome.py WORK (ready | display | window | cancel | quiet SECONDS | park X Y)
import json, sys, time
from gi.repository import Gio, GLib

bus = Gio.bus_get_sync(Gio.BusType.SESSION)
WIDTH, HEIGHT = 1280, 720
RD, SESSION = "org.gnome.Mutter.RemoteDesktop", "org.gnome.Mutter.RemoteDesktop.Session"

def call(name, path, interface, method, args=None):
    return bus.call_sync(name, path, interface, method, args, None, 0, 10000, None).unpack()

def windows():
    good, text = call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", GLib.Variant("(s)", (
        "JSON.stringify(global.get_window_actors().map(a => { let w = a.meta_window, r = w.get_frame_rect();"
        "return [w.get_wm_class(), r.x, r.y, r.width, r.height, w.get_title()]; }))",)))
    return json.loads(json.loads(text)) if good else []

def dialog():
    return next((w for w in windows() if w[0] == "xdg-desktop-portal-gnome"), None)

def until(what, test, seconds=20):
    end = time.time() + seconds
    while time.time() < end:
        got = test()
        if got: return got
        time.sleep(0.1)
    shot("stuck")
    sys.exit("no " + what)

def shot(name):
    call("org.gnome.Shell", "/org/gnome/Shell/Screenshot", "org.gnome.Shell.Screenshot", "Screenshot",
         GLib.Variant("(bbs)", (True, False, sys.argv[1] + "/" + name + ".png")))

class Pointer:
    def __init__(self):
        self.path = call(RD, "/org/gnome/Mutter/RemoteDesktop", RD, "CreateSession")[0]
        call(RD, self.path, SESSION, "Start")
    def move(self, x, y):
        for d in ((9000.0, 9000.0), (float(x + 1 - WIDTH), float(y + 1 - HEIGHT))):
            call(RD, self.path, SESSION, "NotifyPointerMotionRelative", GLib.Variant("(dd)", d)); time.sleep(0.1)
    def click(self, x, y):
        self.move(x, y); time.sleep(0.3)
        for down in (True, False):
            call(RD, self.path, SESSION, "NotifyPointerButton", GLib.Variant("(ib)", (0x110, down))); time.sleep(0.05)
        time.sleep(0.6)

what = sys.argv[2]
if what == "ready":
    def started():
        # The shell takes its name on the bus before its objects are there.
        try:
            return call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", GLib.Variant("(s)", ("Main.layoutManager._startingUp ? 0 : 1",)))[1] == "1"
        except GLib.Error:
            return False
    until("shell", started)
    # A new session begins in the overview of all windows. Leave it, like an operator who starts to work.
    call("org.gnome.Shell", "/org/gnome/Shell", "org.gnome.Shell", "Eval", GLib.Variant("(s)", ("Main.overview.hide()",)))
elif what == "quiet":
    end = time.time() + float(sys.argv[3])
    while time.time() < end:
        try:
            if dialog(): sys.exit("a dialog opened")
        except GLib.Error: pass  # the shell restarts
        time.sleep(0.1)
elif what == "park":
    p = Pointer(); p.move(int(sys.argv[3]), int(sys.argv[4])); print("parked", flush=True); time.sleep(600)
else:
    until("dialog", dialog); time.sleep(1); _, x, y, w, h, title = dialog(); print("   dialog:", title)
    p = Pointer()
    if what == "window":
        p.click(x + w // 2 - 53, y + 180)
        shot("tab")
        p.click(x + w // 2, y + 250)
    shot("before-" + what)
    for _ in range(3):
        p.click(x + 45 if what == "cancel" else x + w - 48, y + 22)
        end = time.time() + 2
        while dialog() and time.time() < end: time.sleep(0.1)
        if not dialog(): sys.exit()
    shot("stuck"); sys.exit("the dialog stays")
