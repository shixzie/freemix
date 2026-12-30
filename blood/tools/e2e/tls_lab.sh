# Sourced: a test authority with four servers' certificates, and FFmpegs of known versions, which tools/ci/peers.sh fetched.
# The names `good`, `wrong` (another host's), `self` (nobody vouches for it) and `old` (it ran out in 2020).
. tools/e2e/present.sh
tls_ffmpeg() { # 7.1|8.1 directory: leaves DIRECTORY/bin/ffmpeg
    peer_file "ffmpeg-$1" ffmpeg.tar.xz
    mkdir "$2"; tar -xJf "$PEER_FILE" -C "$2" --strip-components=1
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
