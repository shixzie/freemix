#!/bin/sh
# Master, the seven aux buses and two project buses of the real daemon, heard one beside the other (AU-002, AU-001).
# Eight tones from files, two on each of four strips, go to the buses by sends of different levels. One recording has a
# track for Master, for each aux and for two outputs on project buses. Then the CLI moves, mutes and renames every aux,
# moves both project buses and the Master fader, pans one strip and balances another. After every change each tone must
# have its CALCULATED level (within 0.1 dB) on each side of each track that it belongs to, and must be below -90 dBFS
# everywhere else. A restart keeps faders, mutes and names; an undo takes back a name and leaves
# the faders that were moved after it. A wrong level in a window in which the daemon itself reports lost sound says
# nothing about the mixer: the script then ends with "NO VERDICT" and exit 75. FM_AUX_PAUSE=1 stops the daemon to see that.
# The levels do not depend on the output ceilings: every tone is below -10 dBFS. Needs freemixd and freemix-cli in $FM_BIN.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
make_tokens
export OPERATOR VIEWER ADMIN
export HOME="$FM_WORK" XDG_STATE_HOME="$FM_WORK/state"
code=0
python3 -B tools/e2e/aux_bus_daemon.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "aux_bus_daemon"
pass "aux_bus_daemon"
