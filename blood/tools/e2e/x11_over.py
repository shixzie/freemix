#!/usr/bin/env python3
"""What x11_capture.sh lays over its coloured window. Each runs until it is ended, after it printed `ready`.
cover X Y W H                      a window of one colour above all others
compositor redirect|idle named|nameless
                                   redirect: every window gets memory of its own, as with a compositor
                                   named: this process calls itself the compositor of the screen
composite                          prints whether the server has the Composite extension, and ends"""
import sys
from Xlib import X, display
from Xlib.ext import composite

def main():
    d = display.Display()
    s = d.screen()
    kind = sys.argv[1]
    if kind == "composite":
        print("yes" if d.has_extension("Composite") else "no")
        return
    if kind == "cover":
        x, y, w, h = map(int, sys.argv[2:6])
        win = s.root.create_window(x, y, w, h, 0, s.root_depth, background_pixel=0xC820C8, override_redirect=True)
        win.map()
        win.configure(stack_mode=X.Above)
    else:
        if sys.argv[2] == "redirect":
            d.composite_query_version()
            s.root.composite_redirect_subwindows(composite.RedirectAutomatic)
        if sys.argv[3] == "named":
            win = s.root.create_window(-10, -10, 1, 1, 0, X.CopyFromParent)
            atom = d.intern_atom("_NET_WM_CM_S0")
            win.set_selection_owner(atom, X.CurrentTime)
            d.sync()
            assert d.get_selection_owner(atom) == win, "another compositor is there"
    d.sync()
    print("ready", flush=True)
    while True:
        d.next_event()

main()
