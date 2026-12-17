#!/usr/bin/env bash
# Succeeds when FILE is signed by a certificate whose CN is SUBJECT, under Microsoft's identity
# verification root. Prints the SHA-256 of that signing certificate.
#
# usage: scripts/ci/authenticode-signer.sh FILE SUBJECT      (needs osslsigncode, openssl)
#
# A signature can carry any certificate, ours included, beside the one that signed. So a CN match
# only nominates a certificate, and osslsigncode then has to confirm it as the signer.
set -euo pipefail

FILE="${1:?usage: authenticode-signer.sh FILE SUBJECT}"
SUBJECT="${2:?usage: authenticode-signer.sh FILE SUBJECT}"
ROOT="$(dirname "$0")/../../ci/certs/microsoft-identity-verification-root-2020.pem"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

osslsigncode extract-signature -pem -in "$FILE" -out "$WORK/sig.pem" > /dev/null
openssl pkcs7 -in "$WORK/sig.pem" -print_certs -out "$WORK/chain.pem" > /dev/null
awk -v dir="$WORK" '/-----BEGIN CERTIFICATE-----/{n++} n{print > (dir "/" n ".crt")}' "$WORK/chain.pem"
for CERT in "$WORK"/*.crt; do
  CN="$(openssl x509 -in "$CERT" -noout -subject -nameopt utf8,-esc_msb,sep_multiline \
    | sed -n 's/^ *CN=//p' | sed -n '1p')"
  [ "$CN" = "$SUBJECT" ] || continue
  LEAF="$(openssl x509 -in "$CERT" -outform DER | openssl dgst -sha256 -r | cut -d' ' -f1)"
  if osslsigncode verify -CAfile "$ROOT" -TSA-CAfile "$ROOT" \
      -require-leaf-hash "sha256:$LEAF" -in "$FILE" > "$WORK/verify.log" 2>&1; then
    echo "$LEAF"
    exit 0
  fi
done
echo "ERROR: $FILE has no valid signature by '$SUBJECT'" >&2
[ ! -f "$WORK/verify.log" ] || cat "$WORK/verify.log" >&2
exit 1
