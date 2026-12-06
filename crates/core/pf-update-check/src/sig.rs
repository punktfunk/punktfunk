//! Detached signatures over exact document bytes (plugin-store index, update manifest).
//!
//! A key is spelled `<algorithm>:<base64 of the raw public key>`. Each algorithm has a
//! signature file of its own beside the document, base64 with whitespace allowed around it:
//!
//! | Algorithm         | Key name     | Key bytes | Signature file         | Signature bytes |
//! | ----------------- | ------------ | --------- | ---------------------- | --------------- |
//! | Ed25519           | `ed25519`    | 32        | `<url>.sig`            | 64              |
//! | ML-DSA-65         | `mldsa65`    | 1952      | `<url>.mldsa65.sig`    | 3309            |
//! | SLH-DSA-SHA2-256s | `slhdsa256s` | 64        | `<url>.slhdsa256s.sig` | 29792           |
//!
//! A document needs a signature from every algorithm the pinned keys name, so forging one
//! takes breaking each of them. ML-DSA and SLH-DSA sign the bytes as they are (pure, not
//! prehashed), with an empty context string. Host re-exports this crate so both products
//! share one verifier.

use anyhow::{bail, Context, Result};
use aws_lc_rs::signature::{UnparsedPublicKey, ED25519, ML_DSA_65};
use slh_dsa::{Sha2_256s, Signature as SlhSignature, VerifyingKey as SlhKey};

/// A signature algorithm a key pins.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Alg {
    Ed25519,
    MlDsa65,
    SlhDsaSha2_256s,
}

impl Alg {
    const ALL: [Alg; 3] = [Alg::Ed25519, Alg::MlDsa65, Alg::SlhDsaSha2_256s];

    /// What a key's spelling starts with, before the colon.
    fn name(self) -> &'static str {
        match self {
            Alg::Ed25519 => "ed25519",
            Alg::MlDsa65 => "mldsa65",
            Alg::SlhDsaSha2_256s => "slhdsa256s",
        }
    }

    fn key_len(self) -> usize {
        match self {
            Alg::Ed25519 => 32,
            Alg::MlDsa65 => 1952,
            Alg::SlhDsaSha2_256s => 64,
        }
    }

    /// Appended to a document's URL, it names the signature file of this algorithm.
    pub fn sig_suffix(self) -> &'static str {
        match self {
            Alg::Ed25519 => ".sig",
            Alg::MlDsa65 => ".mldsa65.sig",
            Alg::SlhDsaSha2_256s => ".slhdsa256s.sig",
        }
    }
}

/// Pinned key, spelled `<algorithm>:<base64 of the raw public key>`.
#[derive(Debug, Clone)]
pub struct PublicKey {
    alg: Alg,
    raw: Vec<u8>,
}

impl PublicKey {
    pub fn parse(s: &str) -> Result<Self> {
        use base64::Engine as _;
        let (name, b64) = s
            .split_once(':')
            .context("public key must be spelled `<algorithm>:<base64>`")?;
        let alg = (Alg::ALL.into_iter().find(|a| a.name() == name))
            .context("public key algorithm must be `ed25519`, `mldsa65` or `slhdsa256s`")?;
        let raw = base64::engine::general_purpose::STANDARD
            .decode(b64.trim())
            .context("public key is not valid base64")?;
        if raw.len() != alg.key_len() {
            let (name, want) = (alg.name(), alg.key_len());
            bail!("{name} public key must be {want} bytes, got {}", raw.len());
        }
        Ok(Self { alg, raw })
    }

    pub fn alg(&self) -> Alg {
        self.alg
    }

    fn verifies(&self, bytes: &[u8], sig: &[u8]) -> bool {
        let raw = self.raw.as_slice();
        match self.alg {
            Alg::Ed25519 => UnparsedPublicKey::new(&ED25519, raw)
                .verify(bytes, sig)
                .is_ok(),
            Alg::MlDsa65 => UnparsedPublicKey::new(&ML_DSA_65, raw)
                .verify(bytes, sig)
                .is_ok(),
            Alg::SlhDsaSha2_256s => {
                let key = SlhKey::<Sha2_256s>::try_from(raw);
                let sig = SlhSignature::<Sha2_256s>::try_from(sig);
                let (Ok(key), Ok(sig)) = (key, sig) else {
                    return false;
                };
                key.try_verify_with_context(bytes, &[], &sig).is_ok()
            }
        }
    }
}

/// The algorithms `keys` pins, each once.
pub fn pinned_algs(keys: &[PublicKey]) -> Vec<Alg> {
    let pinned = |alg: &Alg| keys.iter().any(|k| k.alg == *alg);
    Alg::ALL.into_iter().filter(pinned).collect()
}

/// Exact bytes against the pinned keys. For each algorithm `keys` names, `sigs` must hold a
/// signature of that algorithm that verifies against one of the keys of that algorithm. Two
/// keys of one algorithm are two slots, so rotation is not a flag day.
///
/// The text of a signature is its file: base64, with whitespace allowed around it.
pub fn verify_signatures(
    bytes: &[u8],
    sigs: &[(Alg, impl AsRef<str>)],
    keys: &[PublicKey],
) -> Result<()> {
    use base64::Engine as _;
    if keys.is_empty() {
        bail!("no public key pinned for this source");
    }
    for alg in pinned_algs(keys) {
        let name = alg.name();
        let (_, text) = (sigs.iter().find(|(a, _)| *a == alg))
            .with_context(|| format!("no {name} signature"))?;
        let sig = base64::engine::general_purpose::STANDARD
            .decode(text.as_ref().trim())
            .with_context(|| format!("{name} signature file is not valid base64"))?;
        if !keys.iter().any(|k| k.alg == alg && k.verifies(bytes, &sig)) {
            bail!("{name} signature does not verify against any pinned key");
        }
    }
    Ok(())
}

/// [`verify_signatures`] for a document published with an Ed25519 signature alone. The check
/// fails when a key of another algorithm is pinned.
pub fn verify_signature(bytes: &[u8], sig_text: &str, keys: &[PublicKey]) -> Result<()> {
    verify_signatures(bytes, &[(Alg::Ed25519, sig_text)], keys)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use base64::engine::general_purpose::STANDARD;
    use base64::Engine as _;

    fn ed_only(bytes: &[u8], sig: &str, keys: &[PublicKey]) -> Result<()> {
        verify_signatures(bytes, &[(Alg::Ed25519, sig)], keys)
    }

    pub(crate) fn keypair() -> (String, aws_lc_rs::signature::Ed25519KeyPair) {
        use aws_lc_rs::signature::KeyPair as _;
        let rng = aws_lc_rs::rand::SystemRandom::new();
        let pkcs8 = aws_lc_rs::signature::Ed25519KeyPair::generate_pkcs8(&rng).unwrap();
        let kp = aws_lc_rs::signature::Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).unwrap();
        let key_str = format!("ed25519:{}", STANDARD.encode(kp.public_key().as_ref()));
        (key_str, kp)
    }

    /// An ML-DSA-65 key as it is pinned, and what signs with it: base64 of one signature.
    pub(crate) fn mldsa_keypair() -> (String, impl Fn(&[u8]) -> String) {
        use aws_lc_rs::signature::{KeyPair as _, PqdsaKeyPair, ML_DSA_65_SIGNING};
        let kp = PqdsaKeyPair::generate(&ML_DSA_65_SIGNING).unwrap();
        let key_str = format!("mldsa65:{}", STANDARD.encode(kp.public_key().as_ref()));
        let sign = move |body: &[u8]| {
            let mut sig = vec![0; ML_DSA_65_SIGNING.signature_len()];
            let len = kp.sign(body, &mut sig).unwrap();
            STANDARD.encode(&sig[..len])
        };
        (key_str, sign)
    }

    #[test]
    fn roundtrip_and_tamper() {
        let (key_str, kp) = keypair();
        let keys = vec![PublicKey::parse(&key_str).unwrap()];
        let body = b"the exact bytes";
        let sig = STANDARD.encode(kp.sign(body));

        assert!(ed_only(body, &sig, &keys).is_ok());
        // A `.sig` file written by a shell redirect ends in a newline — tolerated.
        assert!(ed_only(body, &format!("{sig}\n"), &keys).is_ok());
        assert!(ed_only(b"other bytes", &sig, &keys).is_err());
        // No pinned key at all fails closed rather than skipping verification.
        assert!(ed_only(body, &sig, &[]).is_err());
    }

    #[test]
    fn key_format_is_enforced() {
        assert!(PublicKey::parse("6rmlLg1aQ55cgB6icpC5BEpbMJxwPKdGaDQtDcJ0yLI=").is_err());
        assert!(PublicKey::parse("ed25519:not base64!!").is_err());
        assert!(PublicKey::parse("ed25519:AAAA").is_err());
        assert!(PublicKey::parse("rsa:AAAA").is_err());
        // An Ed25519 key under the other algorithm's name is the wrong length for it.
        let (ed, _) = keypair();
        assert!(PublicKey::parse(&ed.replace("ed25519:", "mldsa65:")).is_err());
    }

    /// A valid signature from an unpinned key is still a miss; pinning is the check.
    #[test]
    fn other_signer_refused() {
        let (ours, _) = keypair();
        let (_, theirs) = keypair();
        let keys = vec![PublicKey::parse(&ours).unwrap()];
        let body = b"the exact bytes";
        let sig = STANDARD.encode(theirs.sign(body));
        assert!(ed_only(body, &sig, &keys).is_err());
    }

    /// With both algorithms pinned, a document passes only with both signatures.
    #[test]
    fn every_pinned_algorithm_must_verify() {
        let (ed_key, ed) = keypair();
        let (pq_key, pq_sign) = mldsa_keypair();
        let (_, stranger_sign) = mldsa_keypair();
        let keys: Vec<_> = [&ed_key, &pq_key]
            .map(|k| PublicKey::parse(k).unwrap())
            .into();
        assert_eq!(pinned_algs(&keys), [Alg::Ed25519, Alg::MlDsa65]);

        let body = b"the exact bytes";
        let ed_sig = STANDARD.encode(ed.sign(body));
        let both = |pq_sig: &str| {
            let sigs = [(Alg::Ed25519, ed_sig.as_str()), (Alg::MlDsa65, pq_sig)];
            verify_signatures(body, &sigs, &keys)
        };
        assert!(both(&pq_sign(body)).is_ok());
        assert!(both(&pq_sign(b"other bytes")).is_err());
        assert!(both(&stranger_sign(body)).is_err());
        // The Ed25519 signature does not stand in for the missing one.
        assert!(both(&ed_sig).is_err());
        assert!(ed_only(body, &ed_sig, &keys).is_err());

        // One algorithm pinned asks for that algorithm's signature alone.
        let pq_sig = pq_sign(body);
        let pq_only = [(Alg::MlDsa65, pq_sig.as_str())];
        assert!(verify_signatures(body, &pq_only, &keys[1..]).is_ok());
        assert!(verify_signatures(body, &pq_only, &keys).is_err());
    }

    /// A key and a signature as Bun's `node:crypto` writes them, the index repo's signer.
    #[test]
    fn mldsa65_verifies_a_node_crypto_signature() {
        let key = PublicKey::parse(include_str!("../testdata/mldsa65-interop.pub")).unwrap();
        let sig = include_str!("../testdata/mldsa65-interop.sig");
        let body = b"punktfunk mldsa65 interop vector\n";
        let sigs = [(Alg::MlDsa65, sig)];
        let keys = [key];
        assert!(verify_signatures(body, &sigs, &keys).is_ok());
        assert!(verify_signatures(b"other bytes", &sigs, &keys).is_err());
    }

    /// The bytes the committed SLH-DSA vector signs.
    pub(crate) const SLH_BODY: &[u8] = b"punktfunk slhdsa256s interop vector\n";

    /// The committed SLH-DSA key as it is pinned, and its signature file over [`SLH_BODY`].
    pub(crate) fn slh_vector() -> (&'static str, &'static str) {
        (
            include_str!("../testdata/slhdsa256s-interop.pub"),
            include_str!("../testdata/slhdsa256s-interop.sig"),
        )
    }

    /// A key and a signature as `openssl` 3.6.4 writes them, the update manifest's signer.
    /// A throwaway key made them and was deleted:
    ///
    /// ```sh
    /// openssl genpkey -algorithm SLH-DSA-SHA2-256s -out key.pem
    /// printf 'punktfunk slhdsa256s interop vector\n' > body
    /// openssl pkeyutl -sign -inkey key.pem -rawin -in body -out sig.bin
    /// printf 'slhdsa256s:%s\n' "$(openssl pkey -in key.pem -pubout -outform DER \
    ///   | tail -c 64 | base64 | tr -d '\n')" > slhdsa256s-interop.pub
    /// base64 < sig.bin | tr -d '\n' > slhdsa256s-interop.sig; echo >> slhdsa256s-interop.sig
    /// ```
    #[test]
    fn slhdsa256s_verifies_an_openssl_signature() {
        let (key, sig) = slh_vector();
        let keys = [PublicKey::parse(key).unwrap()];
        let sigs = [(Alg::SlhDsaSha2_256s, sig)];
        assert!(verify_signatures(SLH_BODY, &sigs, &keys).is_ok());
        assert!(verify_signatures(b"other bytes", &sigs, &keys).is_err());
        let mut tampered = SLH_BODY.to_vec();
        tampered[0] ^= 1;
        assert!(verify_signatures(&tampered, &sigs, &keys).is_err());
    }

    /// With all three algorithms pinned, a document passes only with all three signatures.
    #[test]
    fn all_three_pinned_need_all_three() {
        let (ed_key, ed) = keypair();
        let (pq_key, pq_sign) = mldsa_keypair();
        let (slh_key, slh_sig) = slh_vector();
        let keys: Vec<_> = [ed_key.as_str(), &pq_key, slh_key]
            .map(|k| PublicKey::parse(k).unwrap())
            .into();
        let all = [Alg::Ed25519, Alg::MlDsa65, Alg::SlhDsaSha2_256s];
        assert_eq!(pinned_algs(&keys), all);

        let ed_sig = STANDARD.encode(ed.sign(SLH_BODY));
        let pq_sig = pq_sign(SLH_BODY);
        let sigs = [
            (Alg::Ed25519, ed_sig.as_str()),
            (Alg::MlDsa65, &pq_sig),
            (Alg::SlhDsaSha2_256s, slh_sig),
        ];
        assert!(verify_signatures(SLH_BODY, &sigs, &keys).is_ok());
        // Any one signature missing refuses, the SLH-DSA one included.
        for skip in all {
            let short: Vec<_> = sigs.iter().filter(|(a, _)| *a != skip).copied().collect();
            let err = verify_signatures(SLH_BODY, &short, &keys).unwrap_err();
            assert!(err.to_string().contains(skip.name()), "{err}");
        }
        // Another file in the SLH-DSA slot does not stand in.
        let mut swapped = sigs;
        swapped[2].1 = include_str!("../testdata/mldsa65-interop.sig");
        assert!(verify_signatures(SLH_BODY, &swapped, &keys).is_err());
    }

    /// An SLH-DSA key is exactly 64 bytes; the length check runs at parse, before any verify.
    #[test]
    fn slhdsa256s_key_length_is_enforced() {
        let (ed, _) = keypair();
        assert!(PublicKey::parse(&ed.replace("ed25519:", "slhdsa256s:")).is_err());
        let long = format!("slhdsa256s:{}", STANDARD.encode([7u8; 65]));
        assert!(PublicKey::parse(&long).is_err());
        let (slh, _) = slh_vector();
        assert!(PublicKey::parse(&slh.replace("slhdsa256s:", "ed25519:")).is_err());
        assert_eq!(PublicKey::parse(slh).unwrap().alg(), Alg::SlhDsaSha2_256s);
    }
}
