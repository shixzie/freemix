#!/bin/sh
# One stream target with a primary and a backup address in the real daemon, over RTMP, RTMPS and SRT, against
# MediaMTX and nginx: the primary is killed or freezes, comes back, the backup dies, the operator stops and starts.
# Both servers' recordings say what each got and what is missing between them. The policy stands in the Python file.
# No streaming service is contacted. Linux x86-64, as root for apt.
#   STREAM_PARTS="rtmp rtmps srt frozen gone"
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe curl openssl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
. tools/e2e/stream_receivers_install.sh
. tools/e2e/tls_lab.sh
mkdir "$FM_WORK/certs" "$FM_WORK/run"
(cd "$FM_WORK/certs" && tls_certificates)
python3 -B -u tools/e2e/stream_failover.py "$FM_WORK/run" "$FM_WORK/mediamtx/mediamtx" "$FM_WORK/certs" ${STREAM_PARTS:-} || fail "failover between independent receivers"
pass "failover between independent receivers"
