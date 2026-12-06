//! The key exchange two Punktfunk peers offer each other first.
//!
//! [`SECP384R1MLKEM1024`] is RFC 10024's SecP384r1MLKEM1024: a secp384r1 ECDH share and an
//! ML-KEM-1024 share, each from the aws-lc-rs groups rustls ships, joined in the RFC's order.
//! rustls 0.23 lacks the group, so this module composes it. A recorded session stays private
//! while either half holds.
//!
//! [`peer_provider`] offers it ahead of rustls's defaults. Browsers, older peers and public
//! servers do not offer it and settle on X25519MLKEM768 as before. Use the provider only on
//! connections between Punktfunk peers: a public server answers it with a HelloRetryRequest.

use rustls::crypto::aws_lc_rs::{self, kx_group};
use rustls::crypto::{
    ActiveKeyExchange, CompletedKeyExchange, CryptoProvider, SharedSecret, SupportedKxGroup,
};
use rustls::{Error, NamedGroup, PeerMisbehaved, ProtocolVersion};

/// SecP384r1MLKEM1024's code point (RFC 10024 §7.3).
const CODE_POINT: u16 = 0x11ed;
/// An uncompressed secp384r1 point leads both key shares.
const ECDH_SHARE_LEN: usize = 97;
/// An ML-KEM-1024 encapsulation key (client) and its ciphertext (server) are both this long.
const MLKEM_SHARE_LEN: usize = 1568;

/// RFC 10024's SecP384r1MLKEM1024. It offers no bare secp384r1 share beside it, so a peer without
/// the group asks for X25519MLKEM768 rather than settling on a classical curve.
pub static SECP384R1MLKEM1024: &dyn SupportedKxGroup = &P384MlKem1024;

/// rustls's aws-lc-rs provider with [`SECP384R1MLKEM1024`] offered first.
pub fn peer_provider() -> CryptoProvider {
    let mut provider = aws_lc_rs::default_provider();
    provider.kx_groups.insert(0, SECP384R1MLKEM1024);
    provider
}

/// From the number, so a rustls that names the group still compares equal.
fn group() -> NamedGroup {
    NamedGroup::from(CODE_POINT)
}

#[derive(Debug)]
struct P384MlKem1024;

impl SupportedKxGroup for P384MlKem1024 {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        let ecdh = kx_group::SECP384R1.start()?;
        let mlkem = kx_group::MLKEM1024.start()?;
        let share = [ecdh.pub_key(), mlkem.pub_key()].concat();
        Ok(Box::new(Started { ecdh, mlkem, share }))
    }

    /// The server's side: answer the client's share and derive the secret in one step.
    fn start_and_complete(&self, client_share: &[u8]) -> Result<CompletedKeyExchange, Error> {
        let (ecdh_share, mlkem_share) = split(client_share)?;
        let ecdh = kx_group::SECP384R1.start_and_complete(ecdh_share)?;
        let mlkem = kx_group::MLKEM1024.start_and_complete(mlkem_share)?;
        Ok(CompletedKeyExchange {
            group: group(),
            pub_key: [ecdh.pub_key, mlkem.pub_key].concat(),
            secret: join(&ecdh.secret, &mlkem.secret),
        })
    }

    fn name(&self) -> NamedGroup {
        group()
    }

    fn usable_for_version(&self, version: ProtocolVersion) -> bool {
        version == ProtocolVersion::TLSv1_3
    }
}

/// The client's side, from sending its share to reading the server's.
struct Started {
    ecdh: Box<dyn ActiveKeyExchange>,
    mlkem: Box<dyn ActiveKeyExchange>,
    share: Vec<u8>,
}

impl ActiveKeyExchange for Started {
    fn complete(self: Box<Self>, server_share: &[u8]) -> Result<SharedSecret, Error> {
        let (ecdh_share, mlkem_share) = split(server_share)?;
        let ecdh = self.ecdh.complete(ecdh_share)?;
        let mlkem = self.mlkem.complete(mlkem_share)?;
        Ok(join(&ecdh, &mlkem))
    }

    fn pub_key(&self) -> &[u8] {
        &self.share
    }

    fn group(&self) -> NamedGroup {
        group()
    }
}

/// A share's ECDH part and its ML-KEM part. Any other length is the peer's fault.
fn split(share: &[u8]) -> Result<(&[u8], &[u8]), Error> {
    if share.len() != ECDH_SHARE_LEN + MLKEM_SHARE_LEN {
        return Err(Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare));
    }
    Ok(share.split_at(ECDH_SHARE_LEN))
}

/// The 80-byte secret: ECDH's 48 bytes, then ML-KEM's 32 (RFC 10024 §4.3).
fn join(ecdh: &SharedSecret, mlkem: &SharedSecret) -> SharedSecret {
    SharedSecret::from([ecdh.secret_bytes(), mlkem.secret_bytes()].concat())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Both sides derive one 80-byte secret from 1665-byte shares, as RFC 10024 §4 sizes them.
    #[test]
    fn both_sides_agree_on_an_80_byte_secret() {
        let client = SECP384R1MLKEM1024.start().unwrap();
        assert_eq!(client.pub_key().len(), 1665);
        let server = SECP384R1MLKEM1024
            .start_and_complete(client.pub_key())
            .unwrap();
        assert_eq!(server.pub_key.len(), 1665);
        assert_eq!(u16::from(server.group), CODE_POINT);
        let secret = client.complete(&server.pub_key).unwrap();
        assert_eq!(secret.secret_bytes().len(), 80);
        assert_eq!(secret.secret_bytes(), server.secret.secret_bytes());
    }

    #[test]
    fn a_share_of_another_length_is_refused() {
        let share = SECP384R1MLKEM1024.start().unwrap().pub_key().to_vec();
        let short = &share[..share.len() - 1];
        let long = [share.as_slice(), &[0]].concat();
        for bad in [short, long.as_slice()] {
            assert!(matches!(
                SECP384R1MLKEM1024.start_and_complete(bad),
                Err(Error::PeerMisbehaved(PeerMisbehaved::InvalidKeyShare))
            ));
        }
    }

    #[cfg(feature = "quic")]
    mod handshake {
        use super::super::*;
        use crate::tls::PinVerify;
        use rustls::pki_types::pem::PemObject;
        use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
        use rustls::{
            ClientConfig, ClientConnection, HandshakeKind, ServerConfig, ServerConnection,
        };
        use std::sync::Arc;

        fn server(provider: CryptoProvider) -> ServerConnection {
            let (cert_pem, key_pem) = crate::quic::endpoint::generate_identity().unwrap();
            let cert = CertificateDer::from_pem_slice(cert_pem.as_bytes()).unwrap();
            let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).unwrap();
            let cfg = ServerConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert], key)
                .unwrap();
            ServerConnection::new(Arc::new(cfg)).unwrap()
        }

        fn client(provider: CryptoProvider) -> ClientConnection {
            let cfg = ClientConfig::builder_with_provider(Arc::new(provider))
                .with_safe_default_protocol_versions()
                .unwrap()
                .dangerous()
                .with_custom_certificate_verifier(Arc::new(PinVerify::new(None)))
                .with_no_client_auth();
            let name = ServerName::try_from("punktfunk").unwrap();
            ClientConnection::new(Arc::new(cfg), name).unwrap()
        }

        /// The group the two settle on, and whether it cost a HelloRetryRequest.
        fn settle(mut c: ClientConnection, mut s: ServerConnection) -> (u16, HandshakeKind) {
            for _ in 0..16 {
                let mut wire = Vec::new();
                c.write_tls(&mut wire).unwrap();
                feed(&wire, &mut s);
                wire.clear();
                s.write_tls(&mut wire).unwrap();
                feed(&wire, &mut c);
                if !c.is_handshaking() && !s.is_handshaking() {
                    let kx = c.negotiated_key_exchange_group().unwrap().name();
                    return (u16::from(kx), c.handshake_kind().unwrap());
                }
            }
            panic!("handshake did not converge");
        }

        fn feed<C: std::ops::DerefMut<Target = rustls::ConnectionCommon<D>>, D>(
            mut wire: &[u8],
            conn: &mut C,
        ) {
            while !wire.is_empty() {
                conn.read_tls(&mut wire).unwrap();
                conn.process_new_packets().unwrap();
            }
        }

        const X25519MLKEM768: u16 = 0x11ec;

        #[test]
        fn two_peers_settle_on_the_level_5_hybrid() {
            let got = settle(client(peer_provider()), server(peer_provider()));
            assert_eq!(got, (CODE_POINT, HandshakeKind::Full));
        }

        /// A browser or an older client offers rustls's defaults and keeps X25519MLKEM768.
        #[test]
        fn a_client_without_it_keeps_x25519mlkem768() {
            let got = settle(
                client(aws_lc_rs::default_provider()),
                server(peer_provider()),
            );
            assert_eq!(got, (X25519MLKEM768, HandshakeKind::Full));
        }

        /// An older host asks again for X25519MLKEM768 rather than a classical curve.
        #[test]
        fn an_older_host_costs_one_retry_and_stays_post_quantum() {
            let got = settle(
                client(peer_provider()),
                server(aws_lc_rs::default_provider()),
            );
            assert_eq!(
                got,
                (X25519MLKEM768, HandshakeKind::FullWithHelloRetryRequest)
            );
        }

        /// The RFC has no test vectors, so an independent implementation checks the layout:
        /// `PF_OPENSSL=<openssl 3.5+> cargo test -p punktfunk-core --features quic openssl -- --ignored`
        #[test]
        #[ignore = "needs an OpenSSL 3.5 or newer binary in PF_OPENSSL"]
        fn openssl_agrees_in_both_directions() {
            use std::net::{TcpListener, TcpStream};
            use std::process::{Command, Stdio};
            let openssl = std::env::var("PF_OPENSSL").expect("PF_OPENSSL");
            let dir = std::env::temp_dir().join(format!("pf-kx-openssl-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let (cert, key) = crate::quic::endpoint::generate_identity().unwrap();
            std::fs::write(dir.join("cert.pem"), cert).unwrap();
            std::fs::write(dir.join("key.pem"), key).unwrap();
            let group_args = ["-tls1_3", "-groups", "SecP384r1MLKEM1024"];

            // Our server, OpenSSL's client: our server reads OpenSSL's client share.
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let ours = std::thread::spawn(move || {
                let (mut tcp, _) = listener.accept().unwrap();
                let mut conn = server(peer_provider());
                while conn.is_handshaking() {
                    conn.complete_io(&mut tcp).unwrap();
                }
                u16::from(conn.negotiated_key_exchange_group().unwrap().name())
            });
            let status = Command::new(&openssl)
                .args(["s_client", "-connect", &format!("127.0.0.1:{port}")])
                .args(group_args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "openssl s_client failed");
            assert_eq!(ours.join().unwrap(), CODE_POINT);

            // OpenSSL's server, our client: our client reads OpenSSL's server share.
            let port = TcpListener::bind("127.0.0.1:0")
                .unwrap()
                .local_addr()
                .unwrap()
                .port();
            let mut theirs = Command::new(&openssl)
                .args([
                    "s_server",
                    "-www",
                    "-naccept",
                    "1",
                    "-accept",
                    &format!("127.0.0.1:{port}"),
                ])
                .arg("-cert")
                .arg(dir.join("cert.pem"))
                .arg("-key")
                .arg(dir.join("key.pem"))
                .args(group_args)
                .stdout(Stdio::null())
                .spawn()
                .unwrap();
            let mut tcp = (0..50)
                .find_map(|_| {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    TcpStream::connect(("127.0.0.1", port)).ok()
                })
                .expect("openssl s_server did not listen");
            let mut conn = client(peer_provider());
            while conn.is_handshaking() {
                conn.complete_io(&mut tcp).unwrap();
            }
            let got = u16::from(conn.negotiated_key_exchange_group().unwrap().name());
            let _ = theirs.kill();
            let _ = theirs.wait();
            std::fs::remove_dir_all(&dir).ok();
            assert_eq!(got, CODE_POINT);
        }
    }
}
