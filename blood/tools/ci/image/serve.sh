#!/bin/sh
# Inside the container: (re)starts the job server, one process on ports 8791 and 8792. The keys come on standard input, one on a line,
# and stay in memory: /run/fm is no disk. `keys.sh` replaces them without a restart.
#   serve.sh BUILD_FLAGS("--dev" or "") MOST      MOST: how many jobs at once, if memory allows; 1 on a timing machine
# On an older machine without this image, one line does the same; it replaces the two `python3 server…` lines of start.sh (cwd /root/fm):
#   FM_KEYS=/root/fm/keys FM_MOST=3 FM_BLOOD_JOBS=8 FM_TIMEOUT=3000 FM_BUILD_FLAGS=--dev setsid -f python3 -B -P jobserver.py 8791 8792 >server.log 2>&1
set -eu
flags=$1 most=$2
[ -d /run/fm ] || { echo "serve.sh: /run/fm is missing (docker run --tmpfs /run/fm)" >&2; exit 2; }
(umask 077; cat >/run/fm/keys)
grep -qE "^.{32,}$" /run/fm/keys || { echo "serve.sh: no key of 32 characters or more on standard input" >&2; exit 2; }
pkill -f '/opt/fm/jobserver.py' 2>/dev/null && sleep 1 || true
mkdir -p /root/fm /root/ws
env FM_BLOOD_JOBS="$(nproc)" FM_MOST="$most" FM_TIMEOUT=3000 FM_BUILD_FLAGS="$flags" \
    setsid -f python3 -B -P /opt/fm/jobserver.py 8791 8792 >>/root/fm/server.log 2>&1 </dev/null
n=0
until curl -s -o /dev/null http://127.0.0.1:8792/health && curl -s -o /dev/null http://127.0.0.1:8791/health; do
    n=$((n + 1)); [ "$n" -lt 50 ] || { echo "serve.sh: the job server does not answer" >&2; tail -5 /root/fm/server.log >&2; exit 1; }
    sleep 0.2
done
echo "SERVING image=$(cat /opt/fm/image-id) most=$most flags=$flags"
