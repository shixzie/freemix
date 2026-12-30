# Sourced: puts mediamtx, a real RTSP, RTMP, SRT and HLS server, into $FM_WORK/mediamtx. tools/ci/peers.sh fetched it.
. tools/e2e/present.sh
peer_file mediamtx mediamtx.tar.gz
mkdir -p "$FM_WORK/mediamtx"
tar xzf "$PEER_FILE" -C "$FM_WORK/mediamtx" mediamtx || fail "cannot unpack mediamtx"
