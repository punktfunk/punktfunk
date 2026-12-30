#!/usr/bin/env bash
# Build, sign, upload, and self-verify the host UPDATE MANIFEST for one channel
# (planning: host-update-from-web-console.md §3 — the check truth the console trusts).
#
#   https://git.unom.io/api/packages/unom/generic/punktfunk-update/<channel>/manifest.json
#   https://git.unom.io/api/packages/unom/generic/punktfunk-update/<channel>/manifest.json.sig
#   .../manifest.json.mldsa65.sig, .../manifest.json.slhdsa256s.sig   (when their keys are set)
#
# Each signature is over the EXACT manifest bytes, base64 in its file — the format the plugin
# index uses and `pf_update_check::sig::verify_signatures` checks. The public halves are pinned
# in the shared checker (OFFICIAL_UPDATE_KEYS in crates/core/pf-update-check); before signing,
# this script cross-checks each signing key against that constant and refuses on mismatch —
# the most likely deploy mistake is signing with a key no host trusts.
#
# Upload order is manifest THEN signatures: a client caught in the replace window sees a
# mismatched pair and refuses (fail-closed), never a stale-signed document.
#
# Environment:
#   CHANNEL              stable | canary                                   (required)
#   VERSION              the announced host version string                 (required)
#   CI_RUN               CI run number                                     (required for canary)
#   COMMIT               full commit SHA of the build                      (optional; canary)
#   WINDOWS_URL          immutable per-version installer URL               (required for stable)
#   WINDOWS_SHA256       hex sha256 of that installer                      (paired with WINDOWS_URL)
#   WINDOWS_ARM64_URL    the ARM64 installer's immutable URL               (optional; same pins/subject)
#   WINDOWS_ARM64_SHA256 hex sha256 of that installer                      (paired with WINDOWS_ARM64_URL)
#   MACOS_ARM64_URL      the macOS host disk image's immutable URL         (optional)
#   MACOS_ARM64_SHA256   hex sha256 of that disk image                     (paired with MACOS_ARM64_URL)
#   MACOS_ARM64_VERSION  that disk image's own version, when not VERSION   (optional; canary)
#   AUTHENTICODE_SHA256  comma-separated signing-leaf sha256s              (required for stable)
#   AUTHENTICODE_SUBJECT expected signing-cert subject CN — the host then  (required for stable)
#                        demands a trusted chain (S_OK) + this subject
#   WINDOWS_CLIENT_VERSION       the client installer's own version        (optional)
#   WINDOWS_CLIENT_URL           its immutable per-version URL            (paired with the version)
#   WINDOWS_CLIENT_SHA256        hex sha256 of that installer             (paired with the version)
#   WINDOWS_CLIENT_ARM64_URL     the ARM64 client installer, same version (optional)
#   WINDOWS_CLIENT_ARM64_SHA256  hex sha256 of that installer             (paired with its URL)
#   NOTES_FILE           Markdown file with what changed, ≤ 8 KiB        (optional)
#   NOTES_URL            release-notes link (git.unom.io only)             (optional)
#   UPDATE_MANIFEST_KEY  PKCS#8 PEM, the Ed25519 private key               (required to sign)
#   UPDATE_MANIFEST_MLDSA65_KEY     PKCS#8 PEM, ML-DSA-65                  (optional until pinned)
#   UPDATE_MANIFEST_SLHDSA256S_KEY  PKCS#8 PEM, SLH-DSA-SHA2-256s          (optional until pinned)
#   OPENSSL              openssl binary; ML-DSA and SLH-DSA need 3.5+      (default openssl)
#   REQUIRE_KEY=1        missing key is a hard failure (announce/stable)   (optional)
#   REGISTRY_TOKEN       Gitea PAT with write:package                      (required)
#   REGISTRY / OWNER     default git.unom.io / unom
set -euo pipefail

CHANNEL="${CHANNEL:?set CHANNEL=stable|canary}"
VERSION="${VERSION:?set VERSION}"
REGISTRY="${REGISTRY:-git.unom.io}"
OWNER="${OWNER:-unom}"
BASE="https://${REGISTRY}/api/packages/${OWNER}/generic/punktfunk-update/${CHANNEL}"

case "$CHANNEL" in stable|canary) ;; *) echo "CHANNEL must be stable or canary" >&2; exit 1 ;; esac
if [ "$CHANNEL" = canary ] && [ -z "${CI_RUN:-}" ]; then
  echo "canary manifests need CI_RUN (the definitive newer-than axis)" >&2; exit 1
fi
if [ "$CHANNEL" = stable ] && [ -z "${WINDOWS_URL:-}" ]; then
  echo "stable manifests need WINDOWS_URL/WINDOWS_SHA256 (the U1 apply leg)" >&2; exit 1
fi
if [ "$CHANNEL" = stable ] && [ -z "${AUTHENTICODE_SUBJECT:-}" ]; then
  echo "stable manifests need AUTHENTICODE_SUBJECT" >&2; exit 1
fi
if [ "$CHANNEL" = stable ] && [ -z "${AUTHENTICODE_SHA256:-}" ]; then
  echo "stable manifests need AUTHENTICODE_SHA256 for existing clients" >&2; exit 1
fi
if [ -n "${COMMIT:-}" ] && ! printf '%s' "$COMMIT" | grep -Eq '^[0-9a-f]{40}$'; then
  echo "COMMIT must be a full 40-hex commit SHA" >&2; exit 1
fi
if [ -n "${WINDOWS_URL:-}" ] && ! printf '%s' "${WINDOWS_SHA256:-}" | grep -Eq '^[0-9a-f]{64}$'; then
  echo "WINDOWS_SHA256 must be 64 hex chars when WINDOWS_URL is set" >&2; exit 1
fi
if [ -n "${MACOS_ARM64_URL:-}" ] && ! printf '%s' "${MACOS_ARM64_SHA256:-}" | grep -Eq '^[0-9a-f]{64}$'; then
  echo "MACOS_ARM64_SHA256 must be 64 hex chars when MACOS_ARM64_URL is set" >&2; exit 1
fi
for LEG in WINDOWS_CLIENT WINDOWS_CLIENT_ARM64; do
  URL_VAR="${LEG}_URL"; SHA_VAR="${LEG}_SHA256"
  [ -n "${!URL_VAR:-}" ] || continue
  if ! printf '%s' "${!SHA_VAR:-}" | grep -Eq '^[0-9a-f]{64}$' || [ -z "${WINDOWS_CLIENT_VERSION:-}" ]; then
    echo "$URL_VAR needs $SHA_VAR (64 hex chars) and WINDOWS_CLIENT_VERSION" >&2; exit 1
  fi
done
if [ -n "${NOTES_FILE:-}" ] && [ "$(wc -c < "$NOTES_FILE")" -gt 8192 ]; then
  echo "NOTES_FILE is over the 8 KiB every client accepts" >&2; exit 1
fi
if [ -n "${NOTES_FILE:-}" ] && [ "$(tr -d '\n' < "$NOTES_FILE" | LC_ALL=C tr -d '\000-\037\177' | wc -c)" \
    -ne "$(tr -d '\n' < "$NOTES_FILE" | wc -c)" ]; then
  echo "NOTES_FILE carries a control character, which every client refuses" >&2; exit 1
fi
if [ -n "${AUTHENTICODE_SHA256:-}" ] && ! printf '%s' "$AUTHENTICODE_SHA256" \
    | grep -Eq '^[0-9a-fA-F]{64}(,[0-9a-fA-F]{64})*$'; then
  echo "AUTHENTICODE_SHA256 must be comma-separated SHA-256 hex values" >&2; exit 1
fi

# ---- key handling (fail-closed where it matters) --------------------------------------------
if [ -z "${UPDATE_MANIFEST_KEY:-}" ]; then
  if [ "${REQUIRE_KEY:-0}" = 1 ] || case "${GITHUB_REF:-}" in refs/tags/v*) true ;; *) false ;; esac; then
    echo "ERROR: UPDATE_MANIFEST_KEY is not set — refusing to publish an unsigned manifest" >&2
    exit 1
  fi
  echo "WARN: UPDATE_MANIFEST_KEY not set — skipping the ${CHANNEL} update manifest" >&2
  exit 0
fi

OPENSSL="${OPENSSL:-openssl}"
WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

# The pin list lives in the shared checker (crates/core/pf-update-check/src/lib.rs,
# OFFICIAL_UPDATE_KEYS) — one list, so the host and the client can never disagree about who may
# announce a release.
KEYS_FILE="crates/core/pf-update-check/src/lib.rs"
# A MISSING list is fatal, not a warning. This check is the guard against signing with a key
# no build trusts; a stale path that skipped it would publish an unverifiable manifest — the
# exact failure it exists to prevent.
PINS="$(sed -n '/^pub const OFFICIAL_UPDATE_KEYS/,/^];/p' "$KEYS_FILE" 2>/dev/null || true)"
if [ -z "$PINS" ]; then
  echo "ERROR: no OFFICIAL_UPDATE_KEYS in $KEYS_FILE — refusing to sign without the pinned-key cross-check" >&2
  exit 1
fi

# One signature per algorithm, each file beside the manifest (crates/core/pf-update-check/src/sig.rs
# fixes the suffixes and sizes). A pinned algorithm must sign, or every host that pins it refuses
# the manifest. An algorithm with no key pinned yet still signs: a release carries the signature
# before any build pins its key.
LEGS=""; SIGNED=""
while read -r ALG VAR PUBLEN SIGLEN SUFFIX; do
  SECRET="${!VAR:-}"
  PINNED=0; if grep -q "\"$ALG:" <<<"$PINS"; then PINNED=1; fi
  if [ -z "$SECRET" ]; then
    if [ "$PINNED" = 1 ]; then
      echo "ERROR: OFFICIAL_UPDATE_KEYS pins an $ALG key but $VAR is not set — every host that pins it would refuse this manifest" >&2
      exit 1
    fi
    echo "$VAR not set — publishing without an $ALG signature"
    continue
  fi
  KEY="$WORK/$ALG.pem"
  # Tolerate secret stores that mangle newlines into literal \n (the plugin-index signer's fix).
  if printf '%s' "$SECRET" | grep -q '\\n' && ! printf '%s' "$SECRET" | grep -q '^-----BEGIN.*-----$'; then
    printf '%s' "$SECRET" | sed 's/\\n/\n/g' > "$KEY"
  else
    printf '%s\n' "$SECRET" > "$KEY"
  fi
  if ! "$OPENSSL" pkey -in "$KEY" -pubout -outform DER -out "$WORK/$ALG.der" 2>/dev/null; then
    echo "ERROR: $OPENSSL ($("$OPENSSL" version)) can't read $VAR as a key — ML-DSA and SLH-DSA need OpenSSL 3.5 or later" >&2
    exit 1
  fi
  "$OPENSSL" pkey -in "$KEY" -pubout -out "$WORK/$ALG.pub.pem"
  PUB="$ALG:$(tail -c "$PUBLEN" "$WORK/$ALG.der" | base64 | tr -d '\n')"
  # Cross-check: with a key of this algorithm pinned, the signing key must be one of them.
  if [ "$PINNED" = 1 ] && ! grep -qF "\"$PUB\"" <<<"$PINS"; then
    echo "ERROR: signing key $PUB is not pinned in $KEYS_FILE (OFFICIAL_UPDATE_KEYS) — wrong key?" >&2
    exit 1
  fi
  [ "$PINNED" = 1 ] || echo "WARN: no $ALG key is pinned yet; signing with $PUB" >&2
  LEGS="$LEGS $ALG:$SIGLEN:$SUFFIX"
  SIGNED="$SIGNED $ALG"
done <<'EOF'
ed25519 UPDATE_MANIFEST_KEY 32 64 .sig
mldsa65 UPDATE_MANIFEST_MLDSA65_KEY 1952 3309 .mldsa65.sig
slhdsa256s UPDATE_MANIFEST_SLHDSA256S_KEY 64 29792 .slhdsa256s.sig
EOF

# ---- build the manifest ---------------------------------------------------------------------
SERIAL="$(date +%s)"
PUBLISHED_AT="$(date -u +%Y-%m-%dT%H:%M:%SZ)"
MANIFEST="$WORK/manifest.json"

# `printf '%s\n'`, not '%s': an EMPTY value must still hand jq one (empty) input line —
# with no line at all, `jq -R` emits nothing and `--argjson auth ""` is invalid JSON.
# The fallback belts the suspenders.
AUTH_JSON="$(printf '%s\n' "${AUTHENTICODE_SHA256:-}" | jq -R 'split(",") | map(select(length > 0))')"
AUTH_JSON="${AUTH_JSON:-[]}"
jq -n \
  --rawfile notes "${NOTES_FILE:-/dev/null}" \
  --arg client_version "${WINDOWS_CLIENT_VERSION:-}" \
  --arg client_url "${WINDOWS_CLIENT_URL:-}" \
  --arg client_sha "${WINDOWS_CLIENT_SHA256:-}" \
  --arg client_a64_url "${WINDOWS_CLIENT_ARM64_URL:-}" \
  --arg client_a64_sha "${WINDOWS_CLIENT_ARM64_SHA256:-}" \
  --arg channel "$CHANNEL" \
  --arg version "$VERSION" \
  --arg published_at "$PUBLISHED_AT" \
  --arg notes_url "${NOTES_URL:-}" \
  --argjson serial "$SERIAL" \
  --arg win_url "${WINDOWS_URL:-}" \
  --arg win_sha "${WINDOWS_SHA256:-}" \
  --arg a64_url "${WINDOWS_ARM64_URL:-}" \
  --arg a64_sha "${WINDOWS_ARM64_SHA256:-}" \
  --arg mac_url "${MACOS_ARM64_URL:-}" \
  --arg mac_sha "${MACOS_ARM64_SHA256:-}" \
  --arg mac_version "${MACOS_ARM64_VERSION:-}" \
  --argjson auth "$AUTH_JSON" \
  --arg auth_subject "${AUTHENTICODE_SUBJECT:-}" \
  --arg ci_run "${CI_RUN:-}" \
  --arg commit "${COMMIT:-}" \
  '
  def client($url; $sha): {version: $client_version, url: $url, sha256: $sha}
    + (if $auth_subject != "" then {authenticode_subject: $auth_subject} else {} end);
  {schema: 1, channel: $channel, serial: $serial, published_at: $published_at, version: $version}
  + (if $notes_url != "" then {notes_url: $notes_url} else {} end)
  + (if $notes != "" then {notes: $notes} else {} end)
  + (if $ci_run != "" then {ci_run: ($ci_run | tonumber)} else {} end)
  + (if $commit != "" then {commit: $commit} else {} end)
  + (if $win_url != "" then {windows_host: ({url: $win_url, sha256: $win_sha, authenticode_sha256: $auth}
      + (if $auth_subject != "" then {authenticode_subject: $auth_subject} else {} end))} else {} end)
  + (if $a64_url != "" then {windows_host_arm64: ({url: $a64_url, sha256: $a64_sha, authenticode_sha256: $auth}
      + (if $auth_subject != "" then {authenticode_subject: $auth_subject} else {} end))} else {} end)
  + (if $mac_url != "" then {macos_host_arm64: ({url: $mac_url, sha256: $mac_sha}
      + (if $mac_version != "" then {version: $mac_version} else {} end))} else {} end)
  + (if $client_url != "" then {windows_client: client($client_url; $client_sha)} else {} end)
  + (if $client_a64_url != "" then {windows_client_arm64: client($client_a64_url; $client_a64_sha)} else {} end)
  ' > "$MANIFEST"
echo "manifest:"; cat "$MANIFEST"

# ---- sign + local verify --------------------------------------------------------------------
for LEG in $LEGS; do
  IFS=: read -r ALG SIGLEN SUFFIX <<<"$LEG"
  SIG_BIN="$WORK/$ALG.sig.bin"
  "$OPENSSL" pkeyutl -sign -inkey "$WORK/$ALG.pem" -rawin -in "$MANIFEST" -out "$SIG_BIN"
  [ "$(wc -c < "$SIG_BIN")" -eq "$SIGLEN" ] || { echo "ERROR: $ALG signature is not $SIGLEN bytes" >&2; exit 1; }
  SIG="$WORK/manifest.json$SUFFIX"
  base64 < "$SIG_BIN" | tr -d '\n' > "$SIG"; printf '\n' >> "$SIG"
  "$OPENSSL" pkeyutl -verify -pubin -inkey "$WORK/$ALG.pub.pem" -rawin -in "$MANIFEST" -sigfile "$SIG_BIN" >/dev/null
done

# ---- upload (manifest first, then signatures) -----------------------------------------------
: "${REGISTRY_TOKEN:?set REGISTRY_TOKEN}"
upload() { # file url
  curl -fsS -o /dev/null --user "enricobuehler:${REGISTRY_TOKEN}" -X DELETE "$2" 2>/dev/null || true
  curl -fsS -o /dev/null --user "enricobuehler:${REGISTRY_TOKEN}" --upload-file "$1" "$2"
  echo "published: $2"
}
upload "$MANIFEST" "$BASE/manifest.json"
for LEG in $LEGS; do
  SUFFIX="${LEG##*:}"
  upload "$WORK/manifest.json$SUFFIX" "$BASE/manifest.json$SUFFIX"
done

# ---- self-verify the LIVE feed (bytes must round-trip; -L follows the 303) ------------------
curl -fsSL "$BASE/manifest.json" -o "$WORK/live.json"
cmp -s "$MANIFEST" "$WORK/live.json" || { echo "ERROR: live manifest differs from what was uploaded" >&2; exit 1; }
for LEG in $LEGS; do
  IFS=: read -r ALG _ SUFFIX <<<"$LEG"
  curl -fsSL "$BASE/manifest.json$SUFFIX" -o "$WORK/live$SUFFIX"
  cmp -s "$WORK/manifest.json$SUFFIX" "$WORK/live$SUFFIX" \
    || { echo "ERROR: live $ALG signature differs from what was uploaded" >&2; exit 1; }
  "$OPENSSL" pkeyutl -verify -pubin -inkey "$WORK/$ALG.pub.pem" -rawin -in "$WORK/live.json" \
    -sigfile "$WORK/$ALG.sig.bin" >/dev/null
done
echo "OK: ${CHANNEL} update manifest ${VERSION} (serial ${SERIAL}) is live and verifies:${SIGNED}"
