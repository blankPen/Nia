#!/usr/bin/env bash
# A stable code signing identity for this Mac, so a locally packaged Nia.app
# keeps the same macOS permissions across rebuilds.
#
# macOS keys a screen recording (or any other) permission on the app's
# *designated requirement*. An ad-hoc signed app's requirement is its binary's
# cdhash, so every rebuild looks like a new app and macOS asks again. A
# certificate-backed requirement names the certificate instead, so the grant
# survives the rebuild.
#
# Usage: scripts/macos-local-signing.sh          # make it (idempotent)
#        scripts/macos-local-signing.sh --print  # the identity name, if any
#
# The key and certificate live in ~/.nia-signing. Keep a copy: losing the key
# changes the requirement, and macOS asks for the permission once more.
set -euo pipefail

DIR="${NIA_SIGNING_DIR:-$HOME/.nia-signing}"
NAME="${NIA_LOCAL_SIGNING_IDENTITY:-Nia Local Signing}"
PASS="${NIA_LOCAL_SIGNING_PASS:-nia-local}"

if [[ "${1:-}" == "--print" ]]; then
  security find-identity -v -p codesigning 2>/dev/null |
    sed -n "s/.*\"\(.*\)\"/\1/p" | grep -Fx "$NAME" || true
  exit 0
fi

die() {
  echo "$*" >&2
  exit 1
}

mkdir -p "$DIR"
chmod 700 "$DIR"

if [[ ! -f "$DIR/nia-local.key" ]]; then
  # The extensions matter: macOS refuses a certificate without code signing
  # usage for code signing policies.
  openssl req -x509 -newkey rsa:2048 -nodes \
    -keyout "$DIR/nia-local.key" -out "$DIR/nia-local.crt" -days 3650 \
    -subj "/CN=$NAME/" \
    -addext "basicConstraints=critical,CA:TRUE" \
    -addext "keyUsage=critical,digitalSignature,keyEncipherment,keyCertSign" \
    -addext "extendedKeyUsage=codeSigning" 2>/dev/null
  chmod 600 "$DIR/nia-local.key"
fi

# The p12 form macOS imports: OpenSSL's default encryption is too new for the
# keychain.
openssl pkcs12 -export \
  -inkey "$DIR/nia-local.key" -in "$DIR/nia-local.crt" \
  -out "$DIR/nia-local.p12" -passout "pass:$PASS" \
  -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 2>/dev/null
chmod 600 "$DIR/nia-local.p12"

security import "$DIR/nia-local.p12" \
  -k ~/Library/Keychains/login.keychain-db -P "$PASS" -T /usr/bin/codesign >/dev/null
security add-trusted-cert -r trustRoot \
  -k ~/Library/Keychains/login.keychain-db "$DIR/nia-local.crt"

security find-identity -v -p codesigning 2>/dev/null |
  sed -n "s/.*\"\(.*\)\"/\1/p" | grep -Fx "$NAME" >/dev/null ||
  die "the identity didn't take"
echo "$NAME"
