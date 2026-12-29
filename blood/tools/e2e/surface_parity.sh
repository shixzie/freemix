#!/bin/sh
# Cut, fade and T-bar from every surface of one show (SW-001): a console key, an agent, the HTTP API, vMix over TCP and an OSC
# shortcut. After each, every surface names the same Program and Preview, and the recording has each of 100 cuts on one frame.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/surface_parity.py --self-test
python3 -B tools/e2e/surface_parity.py
