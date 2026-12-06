//! What an ML-DSA-87 identity costs a connect, against P-256: the TLS flights' sizes, and the
//! QUIC handshake's time, datagrams and bytes through the host's accept rule, which sends a
//! Retry to every source it has not validated.
//!
//! Ignored: a measurement that prints a table. Shape the path first, e.g. in a Linux container
//! with `NET_ADMIN`: `tc qdisc add dev lo root netem delay 25ms`, then
//! `cargo test -p punktfunk-core --features quic --lib handshake_cost -- --ignored --nocapture`.

use super::{client_config, server_config, AcceptAnyClientCert, DEFAULT_IDLE_TIMEOUT};
use crate::quic::v2::registry::ALPN;
use crate::tls::{HostCerts, PinVerify};
use rustls::pki_types::{pem::PemObject, CertificateDer, PrivateKeyDer};
use std::sync::Arc;
use std::time::Instant;

/// Both ends on P-256, as every client is today, or both on ML-DSA-87, as after the rollover.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Ident {
    P256,
    MlDsa87,
}

struct Setup {
    certs: Arc<HostCerts>,
    p256: (String, String),
    mldsa87: (String, String),
}

impl Setup {
    fn new() -> Self {
        let host_p256 = super::generate_identity().unwrap();
        let host_pq = super::generate_identity_mldsa87().unwrap();
        let certs = HostCerts::from_pem((&host_p256.0, &host_p256.1), (&host_pq.0, &host_pq.1));
        Self {
            certs: Arc::new(certs.unwrap()),
            p256: super::generate_identity().unwrap(),
            mldsa87: super::generate_identity_mldsa87().unwrap(),
        }
    }

    /// A client of `who`: today's offer for P-256, ML-DSA-87 alone after the rollover.
    fn verify(&self, who: Ident) -> PinVerify {
        match who {
            Ident::P256 => PinVerify::new(None),
            Ident::MlDsa87 => PinVerify::new(None).offering(&[rustls::SignatureScheme::ML_DSA_87]),
        }
    }

    fn identity(&self, who: Ident) -> (&str, &str) {
        let (cert, key) = match who {
            Ident::P256 => &self.p256,
            Ident::MlDsa87 => &self.mldsa87,
        };
        (cert, key)
    }
}

/// Bytes `from` writes until it waits, fed whole to `to`.
fn pump(from: &mut rustls::Connection, to: &mut rustls::Connection) -> usize {
    let mut wire = Vec::new();
    while from.wants_write() {
        from.write_tls(&mut wire).unwrap();
    }
    let mut rd = &wire[..];
    while !rd.is_empty() {
        to.read_tls(&mut rd).unwrap();
        to.process_new_packets().unwrap();
    }
    wire.len()
}

/// The TLS 1.3 flights over TCP, as the management API carries them: the client's hello, the
/// host's answer, the client's certificate and finish.
fn flights(setup: &Setup, who: Ident) -> [usize; 3] {
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(crate::tls::peer_provider()))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_client_cert_verifier(Arc::new(AcceptAnyClientCert))
        .with_cert_resolver(setup.certs.clone());
    let (cert, key) = setup.identity(who);
    let client = crate::tls::pinned_builder(setup.verify(who))
        .unwrap()
        .with_client_auth_cert(
            vec![CertificateDer::from_pem_slice(cert.as_bytes()).unwrap()],
            PrivateKeyDer::from_pem_slice(key.as_bytes()).unwrap(),
        )
        .unwrap();
    let name = "punktfunk".try_into().unwrap();
    let mut c = rustls::ClientConnection::new(Arc::new(client), name)
        .unwrap()
        .into();
    let mut s = rustls::ServerConnection::new(Arc::new(server))
        .unwrap()
        .into();
    let hello = pump(&mut c, &mut s);
    let answer = pump(&mut s, &mut c);
    let finish = pump(&mut c, &mut s);
    assert!(!c.is_handshaking() && !s.is_handshaking());
    [hello, answer, finish]
}

/// A host on loopback that accepts as the native plane does, a Retry first when `retry`, and
/// echoes each stream it is opened.
fn host(setup: &Setup, retry: bool) -> quinn::Endpoint {
    let cfg = server_config(setup.certs.clone(), DEFAULT_IDLE_TIMEOUT, &[ALPN]).unwrap();
    let ep = quinn::Endpoint::server(cfg, "127.0.0.1:0".parse().unwrap()).unwrap();
    let accept = ep.clone();
    tokio::spawn(async move {
        while let Some(incoming) = accept.accept().await {
            if retry && !incoming.remote_address_validated() {
                let _ = incoming.retry();
                continue;
            }
            tokio::spawn(async move {
                let Ok(conn) = incoming.await else { return };
                while let Ok((mut tx, mut rx)) = conn.accept_bi().await {
                    let got = rx.read_to_end(64).await.unwrap_or_default();
                    let _ = tx.write_all(&got).await;
                    let _ = tx.finish();
                }
            });
        }
    });
    ep
}

/// One connect: the time until the client holds a connection, the time until the host has
/// echoed a byte, the path's RTT, and the datagrams and bytes each way by then.
struct Dialed {
    ms: f64,
    echo_ms: f64,
    rtt_ms: f64,
    up: [u64; 2],
    down: [u64; 2],
}

async fn dial(host: &quinn::Endpoint, cfg: quinn::ClientConfig) -> Dialed {
    let client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
    let t0 = Instant::now();
    let connecting = client.connect_with(cfg, host.local_addr().unwrap(), "punktfunk");
    let conn = connecting.unwrap().await.unwrap();
    let ms = t0.elapsed().as_secs_f64() * 1e3;
    let (mut tx, mut rx) = conn.open_bi().await.unwrap();
    tx.write_all(b"x").await.unwrap();
    tx.finish().unwrap();
    assert_eq!(rx.read_to_end(64).await.unwrap(), b"x");
    let echo_ms = t0.elapsed().as_secs_f64() * 1e3;
    let rtt = conn.rtt();
    let s = conn.stats();
    conn.close(0u32.into(), b"");
    client.wait_idle().await;
    Dialed {
        ms,
        echo_ms,
        rtt_ms: rtt.as_secs_f64() * 1e3,
        up: [s.udp_tx.datagrams, s.udp_tx.bytes],
        down: [s.udp_rx.datagrams, s.udp_rx.bytes],
    }
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

#[tokio::test]
#[ignore = "measurement: prints handshake sizes and times; shape the path with netem first"]
async fn handshake_cost() {
    const RUNS: usize = 20;
    let setup = Setup::new();
    println!("TLS flights over TCP, bytes: client hello / host answer / client finish");
    for who in [Ident::P256, Ident::MlDsa87] {
        let [hello, answer, finish] = flights(&setup, who);
        println!("  {who:?}: {hello} / {answer} / {finish}");
    }
    println!(
        "QUIC, median of {RUNS}: connected ms / RTTs, echoed ms / RTTs, \
         up datagrams/bytes, down datagrams/bytes"
    );
    // A fresh TLS config for every dial, as a client makes one per connect, so no dial resumes.
    // `token`: a token store kept across dials, which no client keeps today.
    let rows = [
        ("P-256, first contact", Ident::P256, true, false),
        ("ML-DSA-87, first contact", Ident::MlDsa87, true, false),
        ("P-256, kept token", Ident::P256, true, true),
        ("ML-DSA-87, kept token", Ident::MlDsa87, true, true),
        ("P-256, host without Retry", Ident::P256, false, false),
        (
            "ML-DSA-87, host without Retry",
            Ident::MlDsa87,
            false,
            false,
        ),
    ];
    for (label, who, retry, token) in rows {
        let host = host(&setup, retry);
        let store: Arc<dyn quinn::TokenStore> = Arc::new(quinn::TokenMemoryCache::default());
        let cfg = || {
            let mut cfg =
                client_config(setup.verify(who), Some(setup.identity(who)), &[ALPN]).unwrap();
            if token {
                cfg.token_store(store.clone());
            }
            cfg
        };
        if token {
            dial(&host, cfg()).await;
        }
        let mut dials = Vec::new();
        for _ in 0..RUNS {
            dials.push(dial(&host, cfg()).await);
        }
        let at = |f: fn(&Dialed) -> f64| median(dials.iter().map(f).collect());
        let rtt = at(|d| d.rtt_ms);
        let (ms, echo) = (at(|d| d.ms), at(|d| d.echo_ms));
        println!(
            "  {label:<31} {ms:6.1} / {:3.1}  {echo:6.1} / {:3.1}  up {:3}/{:6}  down {:3}/{:6}",
            ms / rtt,
            echo / rtt,
            at(|d| d.up[0] as f64),
            at(|d| d.up[1] as f64),
            at(|d| d.down[0] as f64),
            at(|d| d.down[1] as f64),
        );
        host.close(0u32.into(), b"");
    }
}
