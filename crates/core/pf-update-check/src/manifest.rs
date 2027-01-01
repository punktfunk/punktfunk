//! Signed per-channel JSON that answers "is a newer build out?"
//!
//! Keys are pinned in [`crate::OFFICIAL_UPDATE_KEYS`] and checked by [`crate::sig`].
//! TLS and the serving registry are transport, never trust. Host and Linux client share
//! `version`/`ci_run`/`commit`; ignore a payload leg you do not need
//! (`windows_host`, `windows_host_arm64` for an ARM64 host, `macos_host_arm64` for a Mac,
//! `windows_client` and `windows_client_arm64` for the Windows client).
//!
//! Fail closed: signature over the exact bytes, then strict JSON — HTML stubs
//! never parse. `channel` must match the URL we fetched (canary cannot replay
//! onto stable). `serial` is the anti-downgrade floor the consumer persists.
//! `notes_url` must start with [`NOTES_ORIGIN`].

use crate::sig::{verify_signatures, Alg, PublicKey};
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};

/// Bump on a breaking change. Unknown values fail closed; this build does not guess.
pub const SCHEMA: u32 = 1;

/// Cap on fetched bytes. The real document is <1 KB; 64 KiB is a DoS floor.
pub const MAX_MANIFEST_BYTES: usize = 64 * 1024;

/// Cap on [`Manifest::notes`]. The publisher cuts the text far below it.
pub const MAX_NOTES_BYTES: usize = 8 * 1024;

/// `notes_url` must start with this origin or parse fails.
const NOTES_ORIGIN: &str = "https://git.unom.io/";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Manifest {
    pub schema: u32,
    /// Must equal the channel we fetched; a signed canary replayed onto stable is refused.
    pub channel: String,
    /// Unix seconds, strictly increasing per channel. Freshness uses this, not `published_at`.
    pub serial: u64,
    /// RFC-3339 publish time. Display only.
    #[serde(default)]
    pub published_at: String,
    pub version: String,
    #[serde(default)]
    pub notes_url: String,
    /// What changed, for people: the release notes up to their first section, as Markdown.
    /// English. Empty on canary.
    #[serde(default)]
    pub notes: String,
    /// Canary "newer" axis. Packaging channels spell the same build differently.
    #[serde(default)]
    pub ci_run: Option<u64>,
    /// Full commit SHA of the build. Each workflow numbers its own run, so a canary package
    /// on this commit carries a different `ci_run` and is still current.
    #[serde(default)]
    pub commit: Option<String>,
    /// Other consumers ignore this leg.
    #[serde(default)]
    pub windows_host: Option<WindowsHostAsset>,
    /// The ARM64 host's installer. Absent until the arm64 leg publishes one; an ARM64 host
    /// never falls back to `windows_host`, which would hand it the x64 exe.
    #[serde(default)]
    pub windows_host_arm64: Option<WindowsHostAsset>,
    /// The Apple silicon host's disk image, which a person downloads: a Mac host never applies
    /// it itself. Absent from manifests published before the macOS host.
    #[serde(default)]
    pub macos_host_arm64: Option<MacHostAsset>,
    /// The Windows client's installer. Absent when the release carries none.
    #[serde(default)]
    pub windows_client: Option<WindowsClientAsset>,
    /// The ARM64 client's installer. An ARM64 client never falls back to `windows_client`.
    #[serde(default)]
    pub windows_client_arm64: Option<WindowsClientAsset>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WindowsClientAsset {
    /// The installer's own version. A canary client and host are separate builds, so
    /// [`Manifest::version`] can name a client build that does not exist.
    pub version: String,
    /// Per-version URL, never a `latest/` alias.
    pub url: String,
    pub sha256: String,
    /// Signing-certificate CN. Required on stable.
    #[serde(default)]
    pub authenticode_subject: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct MacHostAsset {
    /// The image's own version, when it is not [`Manifest::version`]: a canary Mac host is a
    /// separate build.
    #[serde(default)]
    pub version: Option<String>,
    /// Per-version URL, never a `latest/` alias.
    pub url: String,
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct WindowsHostAsset {
    /// Per-version URL, never a `latest/` alias — an alias re-upload would race the hash.
    pub url: String,
    pub sha256: String,
    /// Authenticode leaf SHA-256 pins. In the manifest so a pin rotation is not a host release.
    #[serde(default)]
    pub authenticode_sha256: Vec<String>,
    /// Signing-certificate CN. Empty skips the subject check. Survives Azure leaf rotation.
    #[serde(default)]
    pub authenticode_subject: String,
    /// Minimum Windows build (display/preflight only).
    #[serde(default)]
    pub min_os: String,
}

/// Public constructor: the signatures over the exact bytes, then parse. `sigs` holds each
/// signature file as text, one per algorithm the keys pin.
pub fn verify_and_parse(
    bytes: &[u8],
    sigs: &[(Alg, impl AsRef<str>)],
    keys: &[PublicKey],
    expected_channel: &str,
) -> Result<Manifest> {
    verify_signatures(bytes, sigs, keys).context("update manifest signature")?;
    parse_verified(bytes, expected_channel)
}

/// Validate a document already signature-checked. Tests call this without minting keys.
pub fn parse_verified(bytes: &[u8], expected_channel: &str) -> Result<Manifest> {
    if bytes.len() > MAX_MANIFEST_BYTES {
        bail!("manifest is larger than the {MAX_MANIFEST_BYTES}-byte cap");
    }
    let m: Manifest = serde_json::from_slice(bytes).context("update manifest is not valid JSON")?;
    if m.schema != SCHEMA {
        bail!(
            "unsupported manifest schema {} (this build understands {SCHEMA})",
            m.schema
        );
    }
    if m.channel != expected_channel {
        bail!(
            "manifest is for channel `{}` but this build asked for `{expected_channel}`",
            m.channel
        );
    }
    if m.version.is_empty() || m.version.len() > 64 {
        bail!("manifest version is empty or implausibly long");
    }
    if m.serial == 0 {
        bail!("manifest serial is zero");
    }
    if m.notes.len() > MAX_NOTES_BYTES || m.notes.chars().any(|c| c.is_control() && c != '\n') {
        bail!("manifest notes are too long or carry control characters");
    }
    if !m.notes_url.is_empty() && !m.notes_url.starts_with(NOTES_ORIGIN) {
        bail!("manifest notes_url is not on {NOTES_ORIGIN}");
    }
    for (key, asset) in [
        ("windows_host", &m.windows_host),
        ("windows_host_arm64", &m.windows_host_arm64),
    ] {
        if let Some(w) = asset {
            validate_asset(key, w, expected_channel)?;
        }
    }
    for (key, asset) in [
        ("windows_client", &m.windows_client),
        ("windows_client_arm64", &m.windows_client_arm64),
    ] {
        if let Some(c) = asset {
            validate_client(key, c, expected_channel)?;
        }
    }
    if let Some(mac) = &m.macos_host_arm64 {
        validate_download("macos_host_arm64", &mac.url, &mac.sha256)?;
    }
    Ok(m)
}

/// The rules every downloadable asset meets; `key` names the leg in the error.
fn validate_download(key: &str, url: &str, sha256: &str) -> Result<()> {
    if !url.starts_with("https://") {
        bail!("{key}.url must be https");
    }
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("{key}.sha256 is not a hex SHA-256");
    }
    Ok(())
}

/// The per-asset rules; `key` names the leg in the error.
fn validate_asset(key: &str, w: &WindowsHostAsset, expected_channel: &str) -> Result<()> {
    validate_download(key, &w.url, &w.sha256)?;
    if w.authenticode_sha256
        .iter()
        .any(|pin| pin.len() != 64 || !pin.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        bail!("{key}.authenticode_sha256 contains an invalid pin");
    }
    validate_subject(key, &w.authenticode_subject)?;
    if expected_channel == "stable"
        && (w.authenticode_sha256.is_empty() || w.authenticode_subject.is_empty())
    {
        bail!("stable {key} requires an Authenticode leaf pin and subject");
    }
    Ok(())
}

/// The client leg. It carries no leaf pin: every client that reads it checks the subject.
fn validate_client(key: &str, c: &WindowsClientAsset, expected_channel: &str) -> Result<()> {
    validate_download(key, &c.url, &c.sha256)?;
    if c.version.len() > 64 || crate::version::triple(&c.version).is_none() {
        bail!("{key}.version is not a version");
    }
    validate_subject(key, &c.authenticode_subject)?;
    if expected_channel == "stable" && c.authenticode_subject.is_empty() {
        bail!("stable {key} requires an Authenticode subject");
    }
    Ok(())
}

fn validate_subject(key: &str, subject: &str) -> Result<()> {
    if subject.len() > 256 || subject.chars().any(char::is_control) {
        bail!("{key}.authenticode_subject is invalid");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> serde_json::Value {
        serde_json::json!({
            "schema": 1,
            "channel": "stable",
            "serial": 1785400000u64,
            "published_at": "2026-07-30T12:00:00Z",
            "version": "0.23.0",
            "notes_url": "https://git.unom.io/unom/punktfunk/releases/tag/v0.23.0",
            "windows_host": {
                "url": "https://git.unom.io/unom/punktfunk/releases/download/v0.23.0/punktfunk-host-setup-0.23.0.exe",
                "sha256": "aa".repeat(32),
                "authenticode_sha256": ["bb".repeat(32)],
                "authenticode_subject": "unom UG",
                "min_os": "10.0.22621"
            }
        })
    }

    fn bytes(v: &serde_json::Value) -> Vec<u8> {
        serde_json::to_vec(v).unwrap()
    }

    /// Format contract with the CI signer: raw 64-byte sig as base64; key `ed25519:<base64>`.
    #[test]
    fn signed_roundtrip_and_tamper() {
        use base64::Engine as _;
        let (key_str, kp) = crate::sig::tests::keypair();
        let keys = vec![PublicKey::parse(&key_str).unwrap()];

        let body = bytes(&doc());
        let sig = base64::engine::general_purpose::STANDARD.encode(kp.sign(&body));
        let sig = [(Alg::Ed25519, sig)];

        let m = verify_and_parse(&body, &sig, &keys, "stable").unwrap();
        assert_eq!(m.version, "0.23.0");
        assert_eq!(
            m.windows_host.as_ref().unwrap().authenticode_sha256.len(),
            1
        );
        assert_eq!(
            m.windows_host.as_ref().unwrap().authenticode_subject,
            "unom UG"
        );

        let mut tampered = body.clone();
        tampered[10] ^= 1;
        assert!(verify_and_parse(&tampered, &sig, &keys, "stable").is_err());

        assert!(verify_and_parse(&body, &sig, &keys, "canary").is_err());
    }

    #[test]
    fn html_error_page_is_not_a_manifest() {
        let html = b"<a href=\"https://objects.example/x\">See Other</a>.";
        assert!(parse_verified(html, "stable").is_err());
    }

    #[test]
    fn truncated_json_refused() {
        let body = bytes(&doc());
        assert!(parse_verified(&body[..body.len() - 5], "stable").is_err());
    }

    #[test]
    fn wrong_schema_refused() {
        let mut v = doc();
        v["schema"] = serde_json::json!(2);
        assert!(parse_verified(&bytes(&v), "stable").is_err());
    }

    #[test]
    fn zero_serial_refused() {
        let mut v = doc();
        v["serial"] = serde_json::json!(0);
        assert!(parse_verified(&bytes(&v), "stable").is_err());
    }

    #[test]
    fn offsite_notes_url_refused() {
        let mut v = doc();
        v["notes_url"] = serde_json::json!("https://evil.example/notes");
        assert!(parse_verified(&bytes(&v), "stable").is_err());
    }

    #[test]
    fn windows_asset_validation() {
        let mut v = doc();
        v["windows_host"]["sha256"] = serde_json::json!("nothex");
        assert!(parse_verified(&bytes(&v), "stable").is_err());
        let mut v = doc();
        v["windows_host"]["url"] = serde_json::json!("http://git.unom.io/x.exe");
        assert!(parse_verified(&bytes(&v), "stable").is_err());
        let mut v = doc();
        v["windows_host"]["authenticode_sha256"] = serde_json::json!(["nothex"]);
        assert!(parse_verified(&bytes(&v), "stable").is_err());
        let mut v = doc();
        v["windows_host"]["authenticode_subject"] = serde_json::json!("bad\nsubject");
        assert!(parse_verified(&bytes(&v), "stable").is_err());
        // Missing windows_host is valid; not every consumer uses that leg.
        let mut v = doc();
        v.as_object_mut().unwrap().remove("windows_host");
        assert!(parse_verified(&bytes(&v), "stable").is_ok());
    }

    /// The arm64 leg is optional and validated by the same rules as the x64 one.
    #[test]
    fn arm64_asset_is_optional_and_validated() {
        let m = parse_verified(&bytes(&doc()), "stable").unwrap();
        assert!(m.windows_host_arm64.is_none());
        let mut v = doc();
        v["windows_host_arm64"] = v["windows_host"].clone();
        let m = parse_verified(&bytes(&v), "stable").unwrap();
        assert_eq!(
            m.windows_host_arm64.unwrap().url,
            m.windows_host.unwrap().url
        );
        v["windows_host_arm64"]["sha256"] = serde_json::json!("nothex");
        let err = parse_verified(&bytes(&v), "stable")
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("windows_host_arm64."), "{err}");
    }

    /// The Mac leg is optional, needs no Authenticode on stable, and meets the download rules.
    #[test]
    fn mac_asset_is_optional_and_validated() {
        assert!(parse_verified(&bytes(&doc()), "stable")
            .unwrap()
            .macos_host_arm64
            .is_none());
        let mut v = doc();
        v["macos_host_arm64"] = serde_json::json!({
            "url": "https://git.unom.io/unom/punktfunk/releases/download/v0.48.0/Punktfunk-Host-0.48.0-arm64.dmg",
            "sha256": "cc".repeat(32),
        });
        let m = parse_verified(&bytes(&v), "stable").unwrap();
        assert!(m.macos_host_arm64.unwrap().url.ends_with("-arm64.dmg"));
        v["macos_host_arm64"]["url"] = serde_json::json!("http://git.unom.io/x.dmg");
        let err = parse_verified(&bytes(&v), "stable")
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("macos_host_arm64."), "{err}");
    }

    #[test]
    fn stable_windows_asset_requires_both_publisher_bindings() {
        for field in ["authenticode_sha256", "authenticode_subject"] {
            let mut v = doc();
            v["windows_host"].as_object_mut().unwrap().remove(field);
            assert!(parse_verified(&bytes(&v), "stable").is_err());
            v["channel"] = serde_json::json!("canary");
            assert!(parse_verified(&bytes(&v), "canary").is_ok());
        }
    }

    #[test]
    fn oversized_refused() {
        let mut v = doc();
        v["published_at"] = serde_json::json!("x".repeat(MAX_MANIFEST_BYTES));
        assert!(parse_verified(&bytes(&v), "stable").is_err());
    }

    #[test]
    fn client_asset_is_optional_and_validated() {
        let m = parse_verified(&bytes(&doc()), "stable").unwrap();
        assert!(m.windows_client.is_none() && m.windows_client_arm64.is_none());
        for key in ["windows_client", "windows_client_arm64"] {
            let mut good = doc();
            good[key] = serde_json::json!({
                "version": "0.23.0",
                "url": "https://git.unom.io/unom/punktfunk/releases/download/v0.23.0/c.exe",
                "sha256": "dd".repeat(32),
                "authenticode_subject": "unom UG",
            });
            parse_verified(&bytes(&good), "stable").unwrap();
            for (field, bad) in [
                ("version", "newest"),
                ("url", "http://git.unom.io/c.exe"),
                ("sha256", "nothex"),
                ("authenticode_subject", "bad\nsubject"),
                ("authenticode_subject", ""),
            ] {
                let mut v = good.clone();
                v[key][field] = serde_json::json!(bad);
                let err = parse_verified(&bytes(&v), "stable")
                    .unwrap_err()
                    .to_string();
                assert!(err.contains(key), "{field}: {err}");
            }
            good["channel"] = serde_json::json!("canary");
            good[key]
                .as_object_mut()
                .unwrap()
                .remove("authenticode_subject");
            parse_verified(&bytes(&good), "canary").unwrap();
        }
    }

    #[test]
    fn notes_are_bounded_text() {
        let mut v = doc();
        v["notes"] = serde_json::json!("- **Pens.** Tilt arrives.\n- Größe");
        let m = parse_verified(&bytes(&v), "stable").unwrap();
        assert!(m.notes.ends_with("Größe"));
        for bad in ["\u{1b}[31m".to_string(), "x".repeat(MAX_NOTES_BYTES + 1)] {
            v["notes"] = serde_json::json!(bad);
            assert!(parse_verified(&bytes(&v), "stable").is_err());
        }
    }
}
