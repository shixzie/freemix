#!/bin/sh
# VJ-008. Several desks on one universe, multicast, polls and a flood. The only sockets are local loopback, with a desk
# each at 127.0.0.2 and 127.0.0.3, so it runs on Linux only. Needs a quiet machine: it judges frames that are late.
. tools/e2e/lib.sh
[ "$(uname -s)" = Linux ] || lacks "Linux: other systems have one loopback address"
need python3
# A sender that shares nothing with this repository, exactly the release we know.
python3 -m pip install -q --disable-pip-version-check --no-deps --only-binary :all: --require-hashes --target "$FM_WORK/sacn" \
    -r tools/e2e/lighting_requirements.txt >"$FM_WORK/pip.log" 2>&1 || { tail -5 "$FM_WORK/pip.log"; fail "cannot install the sACN sender"; }
need_binary freemixd
need_binary freemix-cli
pick_ports
make_tokens
export HTTP_PORT CONTROL
export FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER"
code=0
python3 -B tools/e2e/lighting_desks.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "several lighting desks"
