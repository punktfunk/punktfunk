//! Certificate-fingerprint hash, the fingerprint-pinning
//! [`ServerCertVerifier`](rustls::client::danger::ServerCertVerifier) (`PinVerify`), the host's
//! choice between its two certificates ([`HostCerts`]), and the checks of a host's signatures over
//! its browser plane's certificate hash and over the keys a paired browser pins next.
//! Trust is the SHA-256 of the host's self-signed leaf (TOFU-pinned), not a CA
//! chain. QUIC connect, game-library HTTP, and the tray status poll share this
//! verifier, and the key exchange in [`kx`]. Behind the light `tls` feature (rustls, webpki and
//! sha2, no QUIC runtime); the heavier `quic` feature pulls it in.

use std::sync::{Arc, Mutex};

/// Blocking HTTP agent over a caller-built `rustls::ClientConfig`, so HTTP can
/// use [`PinVerify`].
#[cfg(feature = "ureq-tls")]
pub mod ureq_agent;

pub mod kx;
pub use kx::peer_provider;

/// Install aws-lc-rs as this process's rustls provider. Call once, early, from `main`.
///
/// A second rustls backend in the tree makes `ClientConfig::builder()` panic
/// instead of inferring one; this call makes the choice explicit. Idempotent:
/// losing the race to another installer is expected — every caller here installs
/// the same provider.
pub fn install_default_provider() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

/// A client config for a Punktfunk host, up to its client-auth choice: [`peer_provider`],
/// rustls's safe protocol versions and `verify`. Finish it with `with_no_client_auth` or
/// `with_client_auth_cert`.
pub fn pinned_builder(
    verify: PinVerify,
) -> Result<
    rustls::ConfigBuilder<rustls::ClientConfig, rustls::client::WantsClientCert>,
    rustls::Error,
> {
    Ok(
        rustls::ClientConfig::builder_with_provider(Arc::new(peer_provider()))
            .with_safe_default_protocol_versions()?
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(verify)),
    )
}

/// A client config for a Punktfunk host that presents `identity` (PEM cert, PKCS#8 key) and
/// checks the host by `verify`. An ML-DSA-87 identity offers the host only ML-DSA-87: a client
/// shows its ML-DSA-87 certificate exactly when it pins the host's, and the host relies on it.
pub fn client_auth_config(
    verify: PinVerify,
    (cert, key): (&str, &str),
) -> Result<rustls::ClientConfig, rustls::Error> {
    use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
    let pem = |e| rustls::Error::General(format!("client identity pem: {e}"));
    let cert = CertificateDer::from_pem_slice(cert.as_bytes()).map_err(pem)?;
    let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).map_err(pem)?;
    let mldsa87 = rustls::SignatureScheme::ML_DSA_87;
    let signer = peer_provider()
        .key_provider
        .load_private_key(key.clone_key())?;
    let verify = match signer.choose_scheme(&[mldsa87]) {
        Some(_) => verify.offering(&[mldsa87]),
        None => verify,
    };
    pinned_builder(verify)?.with_client_auth_cert(vec![cert], key)
}

/// The certificates a host serves to its peers: ECDSA P-256 to a client that offers
/// `ECDSA_NISTP256_SHA256`, ML-DSA-87 to any other.
///
/// An offer of ML-DSA proves nothing. rustls's default verify list offers it, so every client
/// that pins the P-256 certificate offers both. Only a client that offers no ECDSA P-256 can
/// check nothing but ML-DSA.
#[derive(Debug)]
pub struct HostCerts {
    p256: Arc<rustls::sign::CertifiedKey>,
    mldsa87: Arc<rustls::sign::CertifiedKey>,
}

impl HostCerts {
    /// Each identity as a PEM pair, certificate then private key.
    pub fn from_pem(p256: (&str, &str), mldsa87: (&str, &str)) -> Result<Self, rustls::Error> {
        let provider = peer_provider();
        let load = |(cert, key): (&str, &str)| {
            use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
            let pem = |e| rustls::Error::General(format!("host identity pem: {e}"));
            let chain = CertificateDer::pem_slice_iter(cert.as_bytes())
                .collect::<Result<Vec<_>, _>>()
                .map_err(pem)?;
            let key = PrivateKeyDer::from_pem_slice(key.as_bytes()).map_err(pem)?;
            rustls::sign::CertifiedKey::from_der(chain, key, &provider).map(Arc::new)
        };
        Ok(Self {
            p256: load(p256)?,
            mldsa87: load(mldsa87)?,
        })
    }
}

impl rustls::server::ResolvesServerCert for HostCerts {
    fn resolve(
        &self,
        hello: rustls::server::ClientHello<'_>,
    ) -> Option<Arc<rustls::sign::CertifiedKey>> {
        let p256 = rustls::SignatureScheme::ECDSA_NISTP256_SHA256;
        let certs = if hello.signature_schemes().contains(&p256) {
            &self.p256
        } else {
            &self.mldsa87
        };
        Some(certs.clone())
    }
}

/// SHA-256 of the certificate DER — the fingerprint clients pin. Re-exported as
/// `crate::quic::endpoint::cert_fingerprint` for callers that already reach it there.
pub fn cert_fingerprint(cert_der: &[u8]) -> [u8; 32] {
    use sha2::Digest;
    sha2::Sha256::digest(cert_der).into()
}

/// Domain separation for a host key's signature over its browser plane's certificate hash. Host
/// keys also sign X.509, so this signature must not pass for one over anything else. Every key
/// that attests a plane signs the same message: the P-256 identity, the P-384 browser key and
/// the ML-DSA-87 identity.
pub const PLANE_ATTESTATION_CONTEXT: &str = "punktfunk-wt-cert-v1:";

/// Domain separation for the P-256 identity's statement that names the browser key and the
/// ML-DSA-87 identity ([`verify_plane_rollover`]).
pub const PLANE_ROLLOVER_CONTEXT: &str = "punktfunk-wt-pin-v1:";

/// The algorithms a plane attestation or a rollover statement is signed in. Each is matched
/// against the key type in the certificate, so a key of any other type verifies nothing.
const PLANE_ALGS: [&dyn rustls::pki_types::SignatureVerificationAlgorithm; 3] = [
    webpki::aws_lc_rs::ECDSA_P256_SHA256,
    webpki::aws_lc_rs::ECDSA_P384_SHA384,
    webpki::aws_lc_rs::ML_DSA_87,
];

/// Check `sig` over `msg` with the key in `cert_der`, in that key's algorithm if `algs` holds
/// it, and return the certificate's fingerprint ([`cert_fingerprint`]). An ECDSA signature is
/// ASN.1 DER.
fn verify_by_certificate(
    cert_der: &[u8],
    msg: &[u8],
    sig: &[u8],
    algs: &[&dyn rustls::pki_types::SignatureVerificationAlgorithm],
) -> Result<[u8; 32], rustls::Error> {
    use rustls::{CertificateError, Error};
    let der = rustls::pki_types::CertificateDer::from(cert_der);
    let cert = webpki::EndEntityCert::try_from(&der)
        .map_err(|_| Error::InvalidCertificate(CertificateError::BadEncoding))?;
    algs.iter()
        .any(|alg| cert.verify_signature(*alg, msg, sig).is_ok())
        .then(|| cert_fingerprint(cert_der))
        .ok_or(Error::InvalidCertificate(CertificateError::BadSignature))
}

/// Check that the key in `cert_der` vouches for the browser plane whose certificate hashes to
/// `cert_hash_hex`, and return that certificate's fingerprint ([`cert_fingerprint`]).
///
/// `sig` is over [`PLANE_ATTESTATION_CONTEXT`] followed by `cert_hash_hex` as the host published
/// it (lowercase hex), in the algorithm of the certificate's key: ECDSA P-256 with SHA-256 or
/// P-384 with SHA-384 (ASN.1 DER), or ML-DSA-87. The caller still compares the fingerprint with
/// the key it trusts, and `cert_hash_hex` with the certificate the plane shows.
pub fn verify_plane_attestation(
    cert_hash_hex: &str,
    sig: &[u8],
    cert_der: &[u8],
) -> Result<[u8; 32], rustls::Error> {
    let msg = format!("{PLANE_ATTESTATION_CONTEXT}{cert_hash_hex}");
    verify_by_certificate(cert_der, msg.as_bytes(), sig, &PLANE_ALGS)
}

/// What a rollover statement signs: [`PLANE_ROLLOVER_CONTEXT`], then the fingerprints of the
/// P-384 browser certificate and of the ML-DSA-87 identity, each as 64 lowercase hex characters.
pub fn plane_rollover_message(browser_fp: &[u8; 32], mldsa_fp: &[u8; 32]) -> Vec<u8> {
    let hex = |fp: &[u8; 32]| fp.iter().map(|b| format!("{b:02x}")).collect::<String>();
    format!(
        "{PLANE_ROLLOVER_CONTEXT}{}{}",
        hex(browser_fp),
        hex(mldsa_fp)
    )
    .into_bytes()
}

/// Check the statement in which the host's P-256 identity (`host_cert_der`) names the browser
/// key and the ML-DSA-87 identity a paired browser pins next, and return the identity's
/// fingerprint. The caller compares it with the pin it holds before it trusts either new key.
pub fn verify_plane_rollover(
    sig: &[u8],
    host_cert_der: &[u8],
    browser_fp: &[u8; 32],
    mldsa_fp: &[u8; 32],
) -> Result<[u8; 32], rustls::Error> {
    let msg = plane_rollover_message(browser_fp, mldsa_fp);
    verify_by_certificate(host_cert_der, &msg, sig, &PLANE_ALGS)
}

/// Domain separation for a device's ML-DSA-87 statement that it is the device named by a P-256
/// certificate ([`verify_device_rollover`]).
pub const DEVICE_ROLLOVER_CONTEXT: &str = "punktfunk-device-pin-v1:";

/// What a device's rollover statement signs: [`DEVICE_ROLLOVER_CONTEXT`], then the fingerprint
/// of the device's P-256 certificate, which names it, as 64 lowercase hex characters.
pub fn device_rollover_message(name: &[u8; 32]) -> Vec<u8> {
    let hex = name.iter().map(|b| format!("{b:02x}")).collect::<String>();
    format!("{DEVICE_ROLLOVER_CONTEXT}{hex}").into_bytes()
}

/// The device's ML-DSA-87 certificate (DER) and its signature over
/// [`device_rollover_message`] of `name`. `None` when `pq` (certificate and key PEM) is no
/// ML-DSA-87 identity.
pub fn sign_device_rollover(pq: (&str, &str), name: &[u8; 32]) -> Option<(Vec<u8>, Vec<u8>)> {
    use rustls::pki_types::{pem::PemObject as _, CertificateDer, PrivateKeyDer};
    let cert = CertificateDer::from_pem_slice(pq.0.as_bytes()).ok()?;
    let key = PrivateKeyDer::from_pem_slice(pq.1.as_bytes()).ok()?;
    let key = peer_provider().key_provider.load_private_key(key).ok()?;
    let signer = key.choose_scheme(&[rustls::SignatureScheme::ML_DSA_87])?;
    let sig = signer.sign(&device_rollover_message(name)).ok()?;
    Some((cert.to_vec(), sig))
}

/// Check that the ML-DSA-87 key in `cert_der` signed the statement naming the device `name`,
/// and return its certificate's fingerprint: the pin the device offers.
pub fn verify_device_rollover(
    cert_der: &[u8],
    sig: &[u8],
    name: &[u8; 32],
) -> Result<[u8; 32], rustls::Error> {
    let msg = device_rollover_message(name);
    verify_by_certificate(cert_der, &msg, sig, &[webpki::aws_lc_rs::ML_DSA_87])
}

/// Fingerprint-pinning verifier. `pin = Some(sha256)` rejects a leaf that does
/// not hash to `sha256`; `pin = None` accepts any leaf (TOFU) — pair with
/// [`with_observed`](Self::with_observed) so the embedder can persist and pin later.
///
/// Handshake signatures are still verified: `CertificateVerify` proves the peer
/// holds the pinned cert's private key. Skip it and a MITM can replay the
/// (public) cert, match the pin, and finish with its own key.
#[derive(Debug)]
pub struct PinVerify {
    pin: Option<[u8; 32]>,
    observed: Option<Arc<Mutex<Option<[u8; 32]>>>>,
    schemes: Option<Vec<rustls::SignatureScheme>>,
}

impl PinVerify {
    /// Pin `pin` (or accept any when `None`) without recording the leaf. HTTP
    /// clients use this: known pin or accept-any, nothing to persist.
    pub fn new(pin: Option<[u8; 32]>) -> Self {
        Self {
            pin,
            observed: None,
            schemes: None,
        }
    }

    /// Like [`new`](Self::new), and writes the observed leaf fingerprint into
    /// `slot` during the handshake so a TOFU caller can pin it on the next connect.
    pub fn with_observed(pin: Option<[u8; 32]>, slot: Arc<Mutex<Option<[u8; 32]>>>) -> Self {
        Self {
            pin,
            observed: Some(slot),
            schemes: None,
        }
    }

    /// Offer, and accept, only `schemes` for the host's signature. Without this the verifier
    /// offers every scheme aws-lc-rs verifies. A host picks its certificate from this offer
    /// ([`HostCerts`]).
    pub fn offering(mut self, schemes: &[rustls::SignatureScheme]) -> Self {
        self.schemes = Some(schemes.to_vec());
        self
    }

    /// rustls checks the host's scheme against the provider's list, not against our offer.
    fn offered(&self, dss: &rustls::DigitallySignedStruct) -> Result<(), rustls::Error> {
        match &self.schemes {
            Some(s) if !s.contains(&dss.scheme) => {
                Err(rustls::PeerMisbehaved::SignedHandshakeWithUnadvertisedSigScheme.into())
            }
            _ => Ok(()),
        }
    }
}

impl rustls::client::danger::ServerCertVerifier for PinVerify {
    fn verify_server_cert(
        &self,
        end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _server_name: &rustls::pki_types::ServerName<'_>,
        _ocsp: &[u8],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        // Hash the leaf only when a pin must be checked or a slot recorded.
        // Accept-any without recording (unpinned HTTP) skips it.
        if self.pin.is_some() || self.observed.is_some() {
            let fp = cert_fingerprint(end_entity.as_ref());
            if let Some(slot) = &self.observed {
                *slot.lock().unwrap() = Some(fp);
            }
            if let Some(expected) = self.pin {
                if fp != expected {
                    return Err(rustls::Error::InvalidCertificate(
                        rustls::CertificateError::ApplicationVerificationFailure,
                    ));
                }
            }
        }
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.offered(dss)?;
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        self.offered(dss)?;
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.schemes.clone().unwrap_or_else(|| {
            rustls::crypto::aws_lc_rs::default_provider()
                .signature_verification_algorithms
                .supported_schemes()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls::client::danger::ServerCertVerifier;
    use rustls::pki_types::{CertificateDer, ServerName, UnixTime};

    /// Drive the pin check. `verify_server_cert` only hashes the leaf, so arbitrary
    /// bytes stand in for DER here.
    fn verify(v: &PinVerify, cert_bytes: &[u8]) -> std::result::Result<(), rustls::Error> {
        let der = CertificateDer::from(cert_bytes.to_vec());
        let name = ServerName::try_from("punktfunk").unwrap();
        v.verify_server_cert(
            &der,
            &[],
            &name,
            &[],
            UnixTime::since_unix_epoch(std::time::Duration::ZERO),
        )
        .map(|_| ())
    }

    #[test]
    fn matching_pin_accepts_and_mismatch_is_rejected() {
        let cert = b"the-host-leaf-cert";
        let good = cert_fingerprint(cert);
        assert!(verify(&PinVerify::new(Some(good)), cert).is_ok());

        let mut wrong = good;
        wrong[0] ^= 0xff;
        match verify(&PinVerify::new(Some(wrong)), cert) {
            Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            )) => {}
            other => panic!("a pin mismatch must be rejected, got {other:?}"),
        }
    }

    #[test]
    fn no_pin_accepts_any_and_records_the_observed_fingerprint() {
        let cert = b"whatever-the-host-presents";
        let slot = Arc::new(Mutex::new(None));
        let v = PinVerify::with_observed(None, slot.clone());
        assert!(verify(&v, cert).is_ok());
        assert_eq!(*slot.lock().unwrap(), Some(cert_fingerprint(cert)));
    }

    /// A self-signed certificate on `alg`, with the key that signs as it.
    #[cfg(feature = "quic")]
    fn signer(alg: &'static rcgen::SignatureAlgorithm) -> (Vec<u8>, rcgen::KeyPair) {
        let key = rcgen::KeyPair::generate_for(alg).unwrap();
        let params = rcgen::CertificateParams::new(vec!["punktfunk".into()]).unwrap();
        (params.self_signed(&key).unwrap().der().to_vec(), key)
    }

    /// Each key that attests a plane verifies in its own algorithm, under the shared context,
    /// and names its own certificate.
    #[cfg(feature = "quic")]
    #[test]
    fn a_plane_attestation_verifies_in_the_certificate_s_algorithm() {
        use rcgen::SigningKey as _;
        let hash = "ab".repeat(32);
        let msg = format!("{PLANE_ATTESTATION_CONTEXT}{hash}");
        for alg in [
            &rcgen::PKCS_ECDSA_P256_SHA256,
            &rcgen::PKCS_ECDSA_P384_SHA384,
            &rcgen::PKCS_ML_DSA_87,
        ] {
            let (der, key) = signer(alg);
            let sig = key.sign(msg.as_bytes()).unwrap();
            assert_eq!(
                verify_plane_attestation(&hash, &sig, &der).unwrap(),
                cert_fingerprint(&der)
            );
            assert!(verify_plane_attestation(&"cd".repeat(32), &sig, &der).is_err());
            let bare = key.sign(hash.as_bytes()).unwrap();
            assert!(verify_plane_attestation(&hash, &bare, &der).is_err());
            let (other, _) = signer(alg);
            assert!(verify_plane_attestation(&hash, &sig, &other).is_err());
        }
        // P-521 is no plane key, whatever it signs.
        let (der, key) = signer(&rcgen::PKCS_ECDSA_P521_SHA512);
        let sig = key.sign(msg.as_bytes()).unwrap();
        assert!(verify_plane_attestation(&hash, &sig, &der).is_err());
    }

    /// The statement names both new keys, in order. A plane attestation by the same key is not
    /// a statement, and a statement is not an attestation.
    #[cfg(feature = "quic")]
    #[test]
    fn a_rollover_statement_binds_both_new_keys() {
        use rcgen::SigningKey as _;
        let (host, key) = signer(&rcgen::PKCS_ECDSA_P256_SHA256);
        let (browser, mldsa) = ([1u8; 32], [2u8; 32]);
        let sig = key.sign(&plane_rollover_message(&browser, &mldsa)).unwrap();
        assert_eq!(
            verify_plane_rollover(&sig, &host, &browser, &mldsa).unwrap(),
            cert_fingerprint(&host)
        );
        assert!(verify_plane_rollover(&sig, &host, &mldsa, &browser).is_err());
        assert!(verify_plane_rollover(&sig, &host, &browser, &[3; 32]).is_err());
        let hex = |b: &[u8; 32]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let fps = format!("{}{}", hex(&browser), hex(&mldsa));
        assert!(verify_plane_attestation(&fps, &sig, &host).is_err());
        let attested = key
            .sign(format!("{PLANE_ATTESTATION_CONTEXT}{fps}").as_bytes())
            .unwrap();
        assert!(verify_plane_rollover(&attested, &host, &browser, &mldsa).is_err());
    }

    /// A device's statement names the device. Another name, another key, a P-256 key, or a
    /// plane statement by the same key proves nothing.
    #[cfg(feature = "quic")]
    #[test]
    fn a_device_rollover_proof_binds_the_name() {
        use rcgen::SigningKey as _;
        let pq = crate::quic::endpoint::generate_identity_mldsa87().unwrap();
        let name = [5u8; 32];
        let (cert, sig) = sign_device_rollover((&pq.0, &pq.1), &name).unwrap();
        assert_eq!(
            verify_device_rollover(&cert, &sig, &name).unwrap(),
            cert_fingerprint(&cert)
        );
        assert!(verify_device_rollover(&cert, &sig, &[6; 32]).is_err());
        let other = crate::quic::endpoint::generate_identity_mldsa87().unwrap();
        let (other_cert, _) = sign_device_rollover((&other.0, &other.1), &name).unwrap();
        assert!(verify_device_rollover(&other_cert, &sig, &name).is_err());
        let (p256, key) = signer(&rcgen::PKCS_ECDSA_P256_SHA256);
        let p256_sig = key.sign(&device_rollover_message(&name)).unwrap();
        assert!(verify_device_rollover(&p256, &p256_sig, &name).is_err());
        let plane = plane_rollover_message(&name, &[0; 32]);
        let (plane_cert, plane_sig) = {
            let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ML_DSA_87).unwrap();
            let params = rcgen::CertificateParams::new(vec!["punktfunk".into()]).unwrap();
            let der = params.self_signed(&key).unwrap().der().to_vec();
            (der, key.sign(&plane).unwrap())
        };
        assert!(verify_device_rollover(&plane_cert, &plane_sig, &name).is_err());
    }
}
