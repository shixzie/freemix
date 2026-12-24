#!/usr/bin/python3
"""relay_motion.py X Y: a small unmanaged window that changes colour 60 times a second."""
import sys, time
from Xlib import X, display

d = display.Display()
s = d.screen()
win = s.root.create_window(int(sys.argv[1]), int(sys.argv[2]), 160, 90, 0, s.root_depth, background_pixel=0, override_redirect=True)
gc = win.create_gc()
win.map()
n = 0
while True:
    n += 1
    gc.change(foreground=(n * 4 % 256) << 16 | (n * 2 % 256) << 8 | 0x40)
    win.fill_rectangle(gc, 0, 0, 160, 90)
    d.sync()
    time.sleep(1 / 60)
