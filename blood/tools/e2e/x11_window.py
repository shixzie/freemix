#!/usr/bin/env python3
"""A window in four colours for x11_capture.sh. Reads one command per line on stdin:
size W H | move X Y | warp X Y | close. Prints `ready` and `done`."""
import os, socket, sys
from Xlib import X, Xatom, display

COLOURS = (0xC82020, 0x20C820, 0x2020C8, 0xC8C820)  # top left, top right, bottom left, bottom right

def main():
    x, y, w, h = map(int, sys.argv[1:5])
    d = display.Display()
    s = d.screen()
    win = s.root.create_window(x, y, w, h, 0, s.root_depth, background_pixel=0, event_mask=X.ExposureMask | X.StructureNotifyMask)
    win.set_wm_class("quad", "FmQuad")
    win.set_wm_name(sys.argv[5])
    win.set_wm_client_machine(socket.gethostname(), X.CurrentTime)
    win.change_property(d.intern_atom("_NET_WM_PID"), Xatom.CARDINAL, 32, [os.getpid()])
    win.set_wm_normal_hints(flags=1 | 4, min_width=16, min_height=16)
    # No frame, so that the asked place is the real one.
    win.change_property(d.intern_atom("_MOTIF_WM_HINTS"), d.intern_atom("_MOTIF_WM_HINTS"), 32, [2, 0, 0, 0, 0])
    gcs = [win.create_gc(foreground=c) for c in COLOURS]
    win.map()

    def paint(w, h):
        a, b = w // 2, h // 2
        for gc, box in zip(gcs, ((0, 0, a, b), (a, 0, w - a, b), (0, b, a, h - b), (a, b, w - a, h - b))):
            win.fill_rectangle(gc, *box)
        d.sync()

    def settle(seconds):
        import select
        end = __import__("time").time() + seconds
        while __import__("time").time() < end:
            while d.pending_events():
                d.next_event()
            select.select([d.fileno()], [], [], 0.05)
        g = win.get_geometry()
        paint(g.width, g.height)

    settle(1.0)
    print("ready", flush=True)
    for line in sys.stdin:
        p = line.split()
        if p[0] == "size":
            win.configure(width=int(p[1]), height=int(p[2]))
        elif p[0] == "move":
            win.configure(x=int(p[1]), y=int(p[2]))
        elif p[0] == "warp":
            s.root.warp_pointer(int(p[1]), int(p[2]))
        elif p[0] == "close":
            win.destroy()
            d.sync()
            print("done", flush=True)
            return
        d.sync()
        settle(0.3)
        print("done", flush=True)

main()
