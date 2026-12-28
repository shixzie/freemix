#!/bin/sh
# SW-012. With no arguments use only the existing simulated DeckLink cards.
# To feed four physical connectors, explicitly select the paths and duration.
#   sh tools/e2e/output_routes.sh --hour --decklink-ffmpeg /absolute/ffmpeg CARD1 CARD2 CARD3 CARD4
#   python3 tools/e2e/output_routes.py --hour A.mov B.mov C.mov D.mov
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
need_binary freemix-adapter-decklink
if [ "$#" -eq 0 ]; then set -- --quick; fi
if [ "$#" -eq 1 ] && [ "$1" = --quick ]; then
    [ -x /usr/bin/ffmpeg ] && [ -x /usr/bin/python3 ] || fail "the stand-ins need ffmpeg and python3 under /usr/bin"
fi
python3 -B tools/e2e/output_routes_tests.py
exec python3 -B tools/e2e/output_routes_daemon.py "$@"
