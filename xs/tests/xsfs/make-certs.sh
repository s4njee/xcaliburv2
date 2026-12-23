#!/usr/bin/env bash
# Test certificates for xsfs: a CA, a server certificate for xsfs.test and 127.0.0.1, a
# client certificate, and a second ("rogue") CA with a client certificate of its own.
#
#   tests/xsfs/make-certs.sh DIR
set -euo pipefail
mkdir -p "$1"
cd "$1"

ca() {
    openssl req -x509 -new -nodes -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
        -keyout "$1.key" -out "$1.pem" -days 2 -subj "/CN=$2" \
        -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign,cRLSign \
        2>/dev/null
}

# leaf NAME CA CN EXTENDED_KEY_USAGE [SUBJECT_ALT_NAME]
leaf() {
    openssl req -new -nodes -newkey ec -pkeyopt ec_paramgen_curve:P-256 \
        -keyout "$1.key" -out "$1.csr" -subj "/CN=$3" 2>/dev/null
    {
        echo "basicConstraints=CA:FALSE"
        echo "keyUsage=critical,digitalSignature"
        echo "extendedKeyUsage=$4"
        [ -n "${5:-}" ] && echo "subjectAltName=$5"
    } > "$1.ext"
    openssl x509 -req -in "$1.csr" -CA "$2.pem" -CAkey "$2.key" -CAcreateserial \
        -out "$1.pem" -days 2 -extfile "$1.ext" 2>/dev/null
    rm -f "$1.csr" "$1.ext"
}

ca ca "xsfs test CA"
ca rogue "rogue CA"
leaf server ca xsfs.test serverAuth "DNS:xsfs.test,IP:127.0.0.1"
leaf client ca xsfs-client clientAuth
leaf rogue-client rogue xsfs-client clientAuth
