#!/bin/sh
# VJ-008. Several desks on one universe, multicast, polls and a flood. The only sockets are local loopback, with a desk
# each at 127.0.0.2 and 127.0.0.3, so it runs on Linux only. Needs a quiet machine: it judges frames that are late.
#
# Most desks here are packets of its own. One part has the sender of somebody else, the Python package sacn 1.11.0. This
# script installs nothing: without exactly that release it does everything else, prints NEEDS and ends with 77. To have it,
# in a new folder DIR (sha256 4c0c294746c6b8e9290bcc3db7b15483b28a716247d9d762de18597fb703a4fc):
#   python3 -m venv DIR
#   DIR/bin/pip install --no-deps --only-binary :all: --require-hashes -r tools/e2e/lighting_requirements.txt
# and then run this script with FM_SACN_PYTHON=DIR/bin/python3.
. tools/e2e/lib.sh
[ "$(uname -s)" = Linux ] || lacks "Linux: other systems have one loopback address"
need python3
need_binary freemixd
need_binary freemix-cli
pick_ports
make_tokens
export HTTP_PORT CONTROL
export FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER"
code=0
"${FM_SACN_PYTHON:-python3}" -B tools/e2e/lighting_desks.py || code=$?
case "$code" in 75 | 77) exit "$code" ;; esac
[ "$code" = 0 ] || fail "several lighting desks"
