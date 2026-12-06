//! What a browser must know before it can dial the WebTransport plane.
//!
//! Unauthenticated on purpose, and `require_auth` exempts the path: a browser that has never
//! paired holds no client certificate, so there is no credential it could present here. The
//! response carries nothing secret — a certificate hash is what any peer learns by connecting —
//! and it authorises nothing. An on-path attacker who substitutes both the hash and the
//! certificate still cannot complete PAKE pairing, which is where the peer is actually proven
//! (`design/web-client.md` §4).
//!
//! A browser that HAS paired gets more: the host's long-lived certificates and their signatures
//! over the hash above. They chain this plane's throwaway certificate to the keys the browser
//! pinned, which is what a browser cannot do with `serverCertificateHashes` alone. Each
//! signature covers `"punktfunk-wt-cert-v1:" + cert_hash_sha256`. Signatures are hex,
//! certificates base64 DER, and a browser hashes a certificate and compares it with its pin
//! before it trusts the key inside.
//!
//! `404` when the plane is off, so a page can tell "this host does not offer it" from "this host
//! is unreachable".

use crate::mgmt::shared::ApiError;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;
use utoipa::ToSchema;

/// Everything `new WebTransport(url, { serverCertificateHashes })` needs.
#[derive(Serialize, ToSchema)]
pub(crate) struct WebTransportInfo {
    /// UDP port the plane listens on. Not the management port, and not the native plane's.
    port: u16,
    /// Lowercase hex SHA-256 of the leaf certificate DER — the bytes that go in
    /// `serverCertificateHashes[0].value`. The certificate is ECDSA P-384.
    cert_hash_sha256: String,
    /// Unix seconds. Past this the certificate has rotated and the hash above is stale; fetch
    /// again rather than cache. Always under two weeks out — the spec refuses anything longer.
    expires_at: u64,
    /// `allowPooling: true` is a `TypeError` when combined with `serverCertificateHashes`, so a
    /// client must pass this. Stated here because a browser that ignores it fails at Web PKI
    /// validation with no useful error.
    allow_pooling: bool,
    /// The ECDSA-P256-SHA256 signature (ASN.1 DER) by the host's P-256 identity. A browser that
    /// pins that identity MUST check this; one that has not paired cannot, and does not.
    #[serde(skip_serializing_if = "Option::is_none")]
    cert_hash_sig: Option<String>,
    /// The P-256 identity's certificate — the key that verifies `cert_hash_sig`.
    #[serde(skip_serializing_if = "Option::is_none")]
    host_cert_der: Option<String>,
    /// The ECDSA-P384-SHA384 signature (ASN.1 DER) by the host's browser key. This field and the
    /// four after it are always sent; a host before 0.49 sends none of them.
    #[schema(required = false)]
    browser_sig: String,
    /// The browser key's certificate — the key that verifies `browser_sig`.
    #[schema(required = false)]
    browser_cert_der: String,
    /// The ML-DSA-87 signature by the host's ML-DSA-87 identity.
    #[schema(required = false)]
    mldsa_sig: String,
    /// The ML-DSA-87 identity's certificate — the key that verifies `mldsa_sig`.
    #[schema(required = false)]
    mldsa_cert_der: String,
    /// The P-256 identity's ECDSA-P256-SHA256 signature (ASN.1 DER) over
    /// `"punktfunk-wt-pin-v1:"` + the lowercase hex SHA-256 of `browser_cert_der` + that of
    /// `mldsa_cert_der`. A browser that pins the P-256 identity moves its pin to those two keys
    /// on it.
    #[schema(required = false)]
    rollover_sig: String,
}

/// Where to reach the browser plane
#[utoipa::path(
    get,
    path = "/webtransport",
    tag = "host",
    operation_id = "getWebTransport",
    // Override the document-global bearerAuth: a browser has no credential before pairing.
    security(()),
    responses(
        (status = OK, description = "The live certificate hash and port", body = WebTransportInfo),
        (status = NOT_FOUND, description = "The browser plane is not enabled on this host", body = ApiError),
    )
)]
pub(crate) async fn get_webtransport() -> Response {
    match crate::webtransport::published() {
        Some(p) => {
            let a = p.attestation;
            Json(WebTransportInfo {
                port: p.port,
                cert_hash_sha256: p.cert_hash,
                expires_at: p.expires_at,
                allow_pooling: false,
                cert_hash_sig: Some(a.cert_hash_sig),
                host_cert_der: Some(a.host_cert_der),
                browser_sig: a.browser_sig,
                browser_cert_der: a.browser_cert_der,
                mldsa_sig: a.mldsa_sig,
                mldsa_cert_der: a.mldsa_cert_der,
                rollover_sig: a.rollover_sig,
            })
            .into_response()
        }
        None => crate::mgmt::shared::api_error(
            StatusCode::NOT_FOUND,
            "the WebTransport plane is not enabled (--webtransport / PUNKTFUNK_WEBTRANSPORT)",
        ),
    }
}
