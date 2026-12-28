# Sourced: puts mediamtx, a real RTSP, RTMP, SRT and HLS server, into $FM_WORK/mediamtx.
mtx=v1.23.0
mkdir -p "$FM_WORK/mediamtx"
case "$(uname -m)" in # the sums are those of the release's own checksums.sha256
    x86_64) mtx_cpu=amd64 mtx_sum=cd82c51ba450f2a495a54e3a2780c63cfe06fc2686ef453171b71759f1c30bbc ;;
    aarch64) mtx_cpu=arm64 mtx_sum=012019f4a4b63f3b6a0fded157ec849b0731e16a650e074ce0111f6769dbb8ef ;;
    *) echo "NEEDS x86-64 or arm64, for mediamtx"; exit 77 ;;
esac
# Offline workers can supply the same pinned release from their dependency cache.
if [ -n "${FM_MEDIAMTX_ARCHIVE:-}" ]; then
    cp "$FM_MEDIAMTX_ARCHIVE" "$FM_WORK/mediamtx.tar.gz" || fail "cannot copy the mediamtx archive"
else
    curl -sfL -m 120 -o "$FM_WORK/mediamtx.tar.gz" "https://github.com/bluenviron/mediamtx/releases/download/$mtx/mediamtx_${mtx}_linux_$mtx_cpu.tar.gz" || fail "cannot fetch mediamtx"
fi
echo "$mtx_sum  $FM_WORK/mediamtx.tar.gz" | sha256sum -c - >/dev/null 2>&1 || fail "mediamtx is not the release we know"
tar xzf "$FM_WORK/mediamtx.tar.gz" -C "$FM_WORK/mediamtx" mediamtx || fail "cannot unpack mediamtx"
