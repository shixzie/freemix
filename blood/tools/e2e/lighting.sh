#!/bin/sh
# VJ-008. The only sockets in this test are local loopback.
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
pick_ports
make_tokens
export HTTP_PORT CONTROL
export FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" FREEMIX_ADMIN_TOKEN="$ADMIN"
python3 -B tools/e2e/lighting.py || fail "lighting loopback"
