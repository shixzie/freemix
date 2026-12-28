# Sourced: a test authority with four servers' certificates, and FFmpegs of known versions pinned by checksum.
# The names `good`, `wrong` (another host's), `self` (nobody vouches for it) and `old` (it ran out in 2020).
tls_get() { # url sha256 file
    curl -sSfL -m 300 -o "$3" "$1" || { echo "FAIL download of $1"; exit 1; }
    echo "$2  $3" | sha256sum -c - >/dev/null 2>&1 || { echo "FAIL checksum of $1"; exit 1; }
}
tls_ffmpeg() { # 7.1|8.1 directory: leaves DIRECTORY/bin/ffmpeg
    case "$1 $(uname -m)" in # the sums are those of the release's own checksums.sha256
        '7.1 x86_64') set -- "$2" ffmpeg-n7.1.5-12-g1fdbca85aa-linux64-gpl-7.1 c1e6caf48923dd8e6bc5e54d51ba70c321175b8162ae9c414c392990e72f0e79 ;;
        '8.1 x86_64') set -- "$2" ffmpeg-n8.1.2-34-g9b6c8969e0-linux64-gpl-8.1 09fc77be269c7053e438b7e96548e4af97604faf96a42c4a3c56a1ad74c22c0a ;;
        '7.1 aarch64') set -- "$2" ffmpeg-n7.1.5-12-g1fdbca85aa-linuxarm64-gpl-7.1 a9a50c5782ef5e45306d58d1a9a819015b472d8da30ab6a77f15f571c861a71b ;;
        '8.1 aarch64') set -- "$2" ffmpeg-n8.1.2-34-g9b6c8969e0-linuxarm64-gpl-8.1 177e40c91564dec3840096f3bf1ffe696b94330585972462cfc739fa29fe0e1a ;;
        *) echo "FAIL no such FFmpeg here: $1"; exit 1 ;;
    esac
    tls_get "https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-07-31-14-10/$2.tar.xz" "$3" "$1.txz"
    mkdir "$1"; tar -xJf "$1.txz" -C "$1" --strip-components=1; rm "$1.txz"
}
tls_leaf() { # name host-entry date-options...
    n=$1; host=$2; shift 2
    openssl req -newkey rsa:2048 -nodes -keyout "$n.key" -out "$n.csr" -subj "/CN=$n" 2>/dev/null
    printf 'subjectAltName=%s\nbasicConstraints=CA:FALSE\n' "$host" > "$n.ext"
    openssl x509 -req -in "$n.csr" -CA ca.pem -CAkey ca.key -CAcreateserial "$@" -extfile "$n.ext" -out "$n.pem" 2>/dev/null || tls_leaf_dated "$n" "$@" || { echo "FAIL certificate $n"; exit 1; }
}
# tls_leaf_dated NAME -not_before FROM -not_after TO: `openssl x509` takes dates only since 3.4, `openssl ca` always did.
tls_leaf_dated() {
    [ "${2:-}" = -not_before ] || return 1
    : > ca.index; rm -f ca.index.attr
    printf '[ca]\ndefault_ca=c\n[c]\ndatabase=ca.index\nnew_certs_dir=.\ndefault_md=sha256\npolicy=p\nrand_serial=yes\n[p]\ncommonName=supplied\n' > ca.cnf
    openssl ca -batch -notext -config ca.cnf -cert ca.pem -keyfile ca.key -startdate "$3" -enddate "$5" -extfile "$1.ext" -in "$1.csr" -out "$1.pem" 2>/dev/null
}
tls_certificates() { # in the current directory
    here=DNS:localhost,IP:127.0.0.1
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -keyout ca.key -out ca.pem -subj /CN=e2e-ca 2>/dev/null
    tls_leaf good "$here" -days 2
    tls_leaf wrong DNS:impostor.test -days 2
    tls_leaf old "$here" -not_before 20200101000000Z -not_after 20200201000000Z
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -keyout self.key -out self.pem -subj /CN=localhost -addext "subjectAltName=$here" 2>/dev/null
}
