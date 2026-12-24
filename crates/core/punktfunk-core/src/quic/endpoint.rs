//! Shared QUIC endpoint construction (host + client).
//!
//! Transport: keep-alive is on (quinn defaults it off); idle is
//! [`DEFAULT_IDLE_TIMEOUT`], host-tunable. Datagram send buffer is 4 KiB so
//! audio/HID stay latest-wins under congestion. MTU discovery probes to the
//! sealed jumbo size, capped by the peer's advertisement (1472 unless jumbo).
//!
//! TLS: the host offers optional client auth; the client pins the host leaf via
//! [`crate::tls::PinVerify`]. This module only wires the verifier in.
//! Fingerprint helpers stay here so `quic::endpoint::cert_fingerprint` compiles.
//!
//! Jumbo follows the client's adapter toward the host: above 1500 it raises the
//! `max_udp_payload_size` advertisement, without which discovery cannot settle
//! above 1472. `PUNKTFUNK_JUMBO` / `PUNKTFUNK_WIRE_MTU` override it on either end.
//! See `design/shard-payload-reneg.md`.
use std::sync::{Arc, Mutex};

/// 8 s disconnect-detection window. Short enough that a reconnect does not join
/// a lingering session; long enough that a wifi roam does not false-close.
pub const DEFAULT_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Bidirectional streams a client may hold open on the host: the management lane's 16 requests
/// in flight plus as many it answers 429, or a session's control stream and clipboard fetches.
/// cbindgen:ignore
pub const HOST_MAX_BIDI_STREAMS: u32 = 32;

/// The most a client, admitted or not, can make the host hold unread on one connection. Above
/// quinn's 1.25 MB stream window, so one upload keeps its full rate.
/// cbindgen:ignore
pub const HOST_RECEIVE_WINDOW: u32 = 4 << 20;

/// The client's transport. It asks the host to acknowledge within 2 ms, not quinn's 25 ms, so a
/// lost key or button edge on a quiet uplink resends after the RTT plus 2 ms. A gap still draws
/// an immediate ACK (reordering threshold 1). Only the client asks: asked of the client, it would
/// cost an uplink ACK per host audio datagram.
fn client_transport() -> Arc<quinn::TransportConfig> {
    let mut t = stream_transport_idle(DEFAULT_IDLE_TIMEOUT, None);
    let mut ack = quinn::AckFrequencyConfig::default();
    ack.max_ack_delay(Some(std::time::Duration::from_millis(2)))
        .reordering_threshold(quinn::VarInt::from_u32(1));
    t.ack_frequency_config(Some(ack));
    Arc::new(t)
}

/// Idle clamped to 1 s..1 h so the QUIC VarInt millisecond conversion cannot
/// fail. Keep-alive is `min(idle/2, 4s)`: two PINGs per window, one lost PING
/// does not false-close. `initial_rtt` is the RTT a path starts at before its first sample;
/// `None` keeps quinn's own.
fn stream_transport_idle(
    idle: std::time::Duration,
    initial_rtt: Option<std::time::Duration>,
) -> quinn::TransportConfig {
    use std::time::Duration;
    let idle = idle.clamp(Duration::from_secs(1), Duration::from_secs(3600));
    let keep_alive = (idle / 2).min(Duration::from_secs(4));
    let mut t = quinn::TransportConfig::default();
    t.max_idle_timeout(Some(
        quinn::IdleTimeout::try_from(idle).expect("clamped idle timeout is a valid QUIC value"),
    ));
    t.keep_alive_interval(Some(keep_alive));
    if let Some(rtt) = initial_rtt {
        t.initial_rtt(rtt);
    }
    // Eviction is silent (`send_datagram` drop=true returns Ok); counters miss it.
    t.datagram_send_buffer_size(crate::config::DATAGRAM_SEND_BUFFER);
    // Probe to the 1500-MTU IPv4 UDP payload (1472), not quinn's 1452: settle at
    // the ceiling proves the path carries full-size video; settle below sizes it.
    // Stock 1452 would make a healthy path and a constrained one look the same.
    let mut mtud = quinn::MtuDiscoveryConfig::default();
    // Probe to the sealed jumbo datagram so settle can prove a jumbo path; grow
    // stays proof-gated (`native/wire_mtu.rs`). The ceiling is per-endpoint, so it
    // assumes the largest adapter: the search stops at the peer's advertisement,
    // which only a jumbo adapter raises ([`endpoint_config`]).
    let probe_ceiling = match crate::config::jumbo_wire_mtu(u32::MAX) {
        Some(mtu) => {
            let shard = crate::config::jumbo_shard_payload_for(
                mtu,
                std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            );
            crate::config::sealed_datagram_bytes(shard) as u16
        }
        None => crate::config::video_datagram_udp_ceiling() as u16,
    };
    mtud.upper_bound(probe_ceiling);
    t.mtu_discovery_config(Some(mtud));
    t
}

/// Client `max_udp_payload_size` advertisement. A peer's MTU search is
/// `min(probe ceiling, the other side's advertisement)`, so this is what lets the
/// host settle above quinn's default 1472. It is the sealed jumbo size when the
/// adapter toward `host` is above 1500 or an operator forces it; else stock.
///
/// quinn's receive buffer scales with this (~2.9 MiB at 1472, ~18 MiB at jumbo
/// with GRO), so only a jumbo adapter pays for it.
fn endpoint_config(host: Option<std::net::IpAddr>) -> quinn::EndpointConfig {
    let mut cfg = quinn::EndpointConfig::default();
    let jumbo = match host {
        Some(ip) => crate::config::jumbo_wire_mtu_toward(ip),
        None => crate::config::jumbo_wire_mtu(0),
    };
    if let Some(mtu) = jumbo {
        let shard = crate::config::jumbo_shard_payload_for(
            mtu,
            std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
        );
        let accept = crate::config::sealed_datagram_bytes(shard).clamp(1200, 65_527) as u16;
        if cfg.max_udp_payload_size(accept).is_ok() {
            tracing::info!(
                max_udp_payload_size = accept,
                wire_mtu = mtu,
                "jumbo: this endpoint advertises a jumbo QUIC receive ceiling, so the \
                 peer's MTU discovery can prove a jumbo path (it is capped by this value)"
            );
        }
    }
    cfg
}

/// Fresh self-signed identities. Tests/dev only; a host persists its identities and serves
/// through [`server_shared`].
pub fn server(addr: std::net::SocketAddr) -> anyhow_result::Result<quinn::Endpoint> {
    let (cert, key) = generate_identity()?;
    let certs = host_certs_minting_mldsa87(&cert, &key)?;
    let alpns = [super::v2::registry::ALPN];
    Ok(server_shared(addr, certs, DEFAULT_IDLE_TIMEOUT, &alpns)?.0)
}

/// `pkf1`, the protocol before `punktfunk/2`. A host lists it only to answer an older client's
/// PIN ceremony and to refuse everything else that client sends with the wire-version code.
pub const QUIC_ALPN: &[u8] = b"pkf1";

/// The host's socket at `addr`. An IPv6 one hears IPv6 only: it binds beside the IPv4 socket
/// on the same port, and an IPv4 peer never arrives v4-mapped.
fn bind_host_udp(addr: std::net::SocketAddr) -> std::io::Result<std::net::UdpSocket> {
    if addr.is_ipv4() {
        return std::net::UdpSocket::bind(addr);
    }
    use socket2::{Domain, Protocol, Socket, Type};
    let socket = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_only_v6(true)?;
    socket.bind(&addr.into())?;
    Ok(socket.into())
}

/// A host endpoint answering `alpns`, and a clone of its socket for
/// [`MediaSender`](crate::transport::shared::MediaSender). TLS takes the first of the host's
/// ALPNs the client offers, so listing `pkf2` first picks it wherever both ends speak it.
/// Its QUIC packets carry the video mark, as the media does. A host serves each family from
/// an endpoint of its own ([`bind_host_udp`]). Invite packets that arrive on it are dropped.
pub fn server_shared(
    addr: std::net::SocketAddr,
    certs: Arc<crate::tls::HostCerts>,
    idle: std::time::Duration,
    alpns: &[&[u8]],
) -> anyhow_result::Result<(quinn::Endpoint, std::net::UdpSocket)> {
    let (ep, media, _) = server_shared_with_invites(addr, certs, idle, alpns)?;
    Ok((ep, media))
}

/// [`server_shared`], and the invite packets that arrive on its socket. The endpoint never lets
/// a client grease the QUIC fixed bit, so no QUIC packet starts with the byte an invite packet
/// starts with.
pub fn server_shared_with_invites(
    addr: std::net::SocketAddr,
    certs: Arc<crate::tls::HostCerts>,
    idle: std::time::Duration,
    alpns: &[&[u8]],
) -> anyhow_result::Result<(
    quinn::Endpoint,
    std::net::UdpSocket,
    crate::transport::shared::InvitePackets,
)> {
    let server_config = server_config(certs, idle, alpns)?;
    let socket = bind_host_udp(addr)?;
    crate::transport::grow_socket_buffers(&socket);
    let media = socket.try_clone()?;
    let runtime = quinn::default_runtime()
        .ok_or_else(|| anyhow_result::Error::msg("no async runtime found".into()))?;
    let (socket, invites) = crate::transport::shared::host_socket(socket, &*runtime)?;
    let mut cfg = quinn::EndpointConfig::default();
    cfg.grease_quic_bit(false);
    let ep = quinn::Endpoint::new_with_abstract_socket(cfg, Some(server_config), socket, runtime)?;
    Ok((ep, media, invites))
}

fn server_config(
    certs: Arc<crate::tls::HostCerts>,
    idle: std::time::Duration,
    alpns: &[&[u8]],
) -> anyhow_result::Result<quinn::ServerConfig> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    // Client auth is offered, not required: a missing cert still handshakes;
    // pairing decides at the app layer. Presented certs are fingerprinted after.
    let provider = Arc::new(crate::tls::peer_provider());
    let mut rustls_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| anyhow_result::Error::msg(format!("server config: {e}")))?
        .with_client_cert_verifier(Arc::new(AcceptAnyClientCert))
        .with_cert_resolver(certs);
    rustls_cfg.alpn_protocols = alpns.iter().map(|a| a.to_vec()).collect();
    let quic_cfg = quinn::crypto::rustls::QuicServerConfig::try_from(rustls_cfg)
        .map_err(|e| anyhow_result::Error::msg(format!("quic server config: {e}")))?;
    let mut server_config = quinn::ServerConfig::with_crypto(Arc::new(quic_cfg));
    // The host's media waits out quinn's path validation after a client changes IP, and that
    // timer starts from this RTT.
    let initial_rtt = crate::transport::shared::HOST_INITIAL_RTT;
    let mut transport = stream_transport_idle(idle, Some(initial_rtt));
    // No client opens a unidirectional stream, and the host accepts none on this plane.
    transport
        .max_concurrent_uni_streams(0u32.into())
        .max_concurrent_bidi_streams(HOST_MAX_BIDI_STREAMS.into())
        .receive_window(HOST_RECEIVE_WINDOW.into());
    server_config.transport_config(Arc::new(transport));
    Ok(server_config)
}

/// Fresh self-signed ECDSA P-256 PEM identity for a client to persist and present on connect.
pub fn generate_identity() -> anyhow_result::Result<(String, String)> {
    let cert = rcgen::generate_simple_self_signed(vec!["punktfunk-client".into()])
        .map_err(|e| anyhow_result::Error::msg(format!("self-signed cert: {e}")))?;
    Ok((cert.cert.pem(), cert.signing_key.serialize_pem()))
}

/// [`generate_identity`] on an ML-DSA-87 key.
pub fn generate_identity_mldsa87() -> anyhow_result::Result<(String, String)> {
    let err = |e: rcgen::Error| anyhow_result::Error::msg(format!("self-signed cert: {e}"));
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ML_DSA_87).map_err(err)?;
    let params = rcgen::CertificateParams::new(vec!["punktfunk-client".into()]).map_err(err)?;
    let cert = params.self_signed(&key).map_err(err)?;
    Ok((cert.pem(), key.serialize_pem()))
}

/// `cert_pem` and `key_pem` as a host's P-256 identity, beside an ML-DSA-87 one minted here.
/// Tests and demo hosts; a host persists both.
pub fn host_certs_minting_mldsa87(
    cert_pem: &str,
    key_pem: &str,
) -> anyhow_result::Result<Arc<crate::tls::HostCerts>> {
    let (pq_cert, pq_key) = generate_identity_mldsa87()?;
    crate::tls::HostCerts::from_pem((cert_pem, key_pem), (&pq_cert, &pq_key))
        .map(Arc::new)
        .map_err(|e| anyhow_result::Error::msg(format!("host certs: {e}")))
}

/// Client-leaf SHA-256 on the host side of `conn`, if the peer presented one.
pub fn peer_fingerprint(conn: &quinn::Connection) -> Option<[u8; 32]> {
    let identity = conn.peer_identity()?;
    let certs = identity
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .ok()?;
    certs.first().map(|c| cert_fingerprint(c.as_ref()))
}

/// Re-export of [`crate::tls::cert_fingerprint`] so `quic::endpoint::cert_fingerprint` stays.
pub use crate::tls::cert_fingerprint;

/// SHA-256 of the PEM's DER. Must match the client's on-wire hash (pairing UX).
pub fn fingerprint_of_pem(cert_pem: &str) -> anyhow_result::Result<[u8; 32]> {
    use rustls::pki_types::pem::PemObject;
    let der = rustls::pki_types::CertificateDer::from_pem_slice(cert_pem.as_bytes())
        .map_err(|e| anyhow_result::Error::msg(format!("cert pem: {e}")))?;
    Ok(cert_fingerprint(der.as_ref()))
}

/// Skip host-cert verification. For TOFU that persists the observed pin, use [`client_pinned`].
pub fn client_insecure() -> anyhow_result::Result<quinn::Endpoint> {
    client_pinned(None).0
}

/// Endpoint plus the slot [`crate::tls::PinVerify`] writes the observed host fingerprint into.
pub type PinnedClient = (
    anyhow_result::Result<quinn::Endpoint>,
    Arc<Mutex<Option<[u8; 32]>>>,
);

/// The wildcard a client socket binds to reach `remote`: its family, any port. A client
/// socket carries one family, so an IPv4 dial runs as it does without IPv6.
fn client_bind(remote: std::net::IpAddr) -> std::net::SocketAddr {
    match remote {
        std::net::IpAddr::V4(_) => (std::net::Ipv4Addr::UNSPECIFIED, 0).into(),
        std::net::IpAddr::V6(_) => (std::net::Ipv6Addr::UNSPECIFIED, 0).into(),
    }
}

/// Host-leaf pin. `Some(sha256)` rejects a mismatch; `None` is TOFU. Either way
/// the observed fingerprint is written to the returned slot during the handshake.
/// An IPv4 endpoint: tests and tools dial loopback.
pub fn client_pinned(pin: Option<[u8; 32]>) -> PinnedClient {
    client_pinned_with_identity(pin, None, std::net::Ipv4Addr::LOCALHOST.into())
}

/// [`client_pinned`] plus optional PEM client identity (TLS client auth), on a socket of
/// `remote`'s family.
pub fn client_pinned_with_identity(
    pin: Option<[u8; 32]>,
    identity: Option<(&str, &str)>,
    remote: std::net::IpAddr,
) -> PinnedClient {
    client_pinned_offering(pin, identity, &[super::v2::registry::ALPN], remote)
}

/// [`client_pinned_with_identity`] offering `alpns`, in order.
pub fn client_pinned_offering(
    pin: Option<[u8; 32]>,
    identity: Option<(&str, &str)>,
    alpns: &[&[u8]],
    remote: std::net::IpAddr,
) -> PinnedClient {
    let observed = Arc::new(Mutex::new(None));
    let ep = (|| {
        let verify = crate::tls::PinVerify::with_observed(pin, observed.clone());
        let client_cfg = client_config(verify, identity, alpns)?;
        // `Endpoint::client` hardcodes `EndpointConfig::default()` (1472-byte
        // `max_udp_payload_size`), which would cap the host's MTU search. Build by
        // hand so [`endpoint_config`] can advertise jumbo.
        let socket = std::net::UdpSocket::bind(client_bind(remote))?;
        let runtime = quinn::default_runtime()
            .ok_or_else(|| anyhow_result::Error::msg("no async runtime found".into()))?;
        let mut ep = quinn::Endpoint::new(endpoint_config(None), None, socket, runtime)?;
        ep.set_default_client_config(client_cfg);
        Ok(ep)
    })();
    (ep, observed)
}

/// A client endpoint and the media it receives, on one shared socket
/// ([`crate::transport::shared`]).
pub type SharedClient = (
    anyhow_result::Result<(quinn::Endpoint, crate::transport::shared::ClientMedia)>,
    Arc<Mutex<Option<[u8; 32]>>>,
);

/// [`client_pinned_with_identity`] on one socket for QUIC and media, offering `alpns` in
/// order. The endpoint never lets the host grease the QUIC fixed bit, which is what keeps a
/// QUIC packet from reading as media. The media side is the session's transport once the host
/// answers `pkf2`. The socket takes `remote`'s family. `video` is a dial that streams: the
/// adapter toward `remote` then decides jumbo ([`endpoint_config`]).
pub fn client_shared(
    pin: Option<[u8; 32]>,
    identity: Option<(&str, &str)>,
    alpns: &[&[u8]],
    remote: std::net::IpAddr,
    video: bool,
) -> SharedClient {
    let socket = std::net::UdpSocket::bind(client_bind(remote));
    client_shared_on(socket, pin, identity, alpns, remote, video)
}

/// [`client_shared`] on a socket the caller bound: one whose join opened the path to `remote`.
pub(crate) fn client_shared_on(
    socket: std::io::Result<std::net::UdpSocket>,
    pin: Option<[u8; 32]>,
    identity: Option<(&str, &str)>,
    alpns: &[&[u8]],
    remote: std::net::IpAddr,
    video: bool,
) -> SharedClient {
    let observed = Arc::new(Mutex::new(None));
    let ep = (|| {
        let verify = crate::tls::PinVerify::with_observed(pin, observed.clone());
        let client_cfg = client_config(verify, identity, alpns)?;
        let (socket, media) = crate::transport::shared::client_socket_on(socket?)?;
        let runtime = quinn::default_runtime()
            .ok_or_else(|| anyhow_result::Error::msg("no async runtime found".into()))?;
        let mut cfg = endpoint_config(video.then_some(remote));
        cfg.grease_quic_bit(false);
        let mut ep = quinn::Endpoint::new_with_abstract_socket(cfg, None, socket, runtime)?;
        ep.set_default_client_config(client_cfg);
        Ok((ep, media))
    })();
    (ep, observed)
}

fn client_config(
    verify: crate::tls::PinVerify,
    identity: Option<(&str, &str)>,
    alpns: &[&[u8]],
) -> anyhow_result::Result<quinn::ClientConfig> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let mut rustls_cfg = match identity {
        None => crate::tls::pinned_builder(verify).map(|b| b.with_no_client_auth()),
        Some(identity) => crate::tls::client_auth_config(verify, identity),
    }
    .map_err(|e| anyhow_result::Error::msg(format!("client config: {e}")))?;
    rustls_cfg.alpn_protocols = alpns.iter().map(|a| a.to_vec()).collect();
    let quic_cfg = quinn::crypto::rustls::QuicClientConfig::try_from(rustls_cfg)
        .map_err(|e| anyhow_result::Error::msg(format!("quic client config: {e}")))?;
    let mut client_cfg = quinn::ClientConfig::new(Arc::new(quic_cfg));
    client_cfg.transport_config(client_transport());
    Ok(client_cfg)
}

/// The `punktfunk/2` media secrets of session `session_id` on `conn`, from its TLS exporter.
/// Both ends call this with the same arguments and hold the same keys; none crosses the wire.
pub fn media_keys(
    conn: &quinn::Connection,
    session_id: &[u8; 16],
    suite: crate::crypto::MediaSuite,
) -> Option<crate::crypto::MediaKeys> {
    use zeroize::Zeroize;
    let mut out = [0u8; 32];
    conn.export_keying_material(
        &mut out,
        super::v2::registry::MEDIA_EXPORTER_LABEL,
        session_id,
    )
    .ok()?;
    let keys = crate::crypto::MediaKeys::derive(&out, suite);
    out.zeroize();
    Some(keys)
}

/// Whether a dial ended on TLS alert `alert`, from either end.
fn ended_on_alert(e: &quinn::ConnectionError, alert: u8) -> bool {
    let alert = quinn::TransportErrorCode::crypto(alert);
    match e {
        quinn::ConnectionError::ConnectionClosed(c) => c.error_code == alert,
        quinn::ConnectionError::TransportError(t) => t.code == alert,
        _ => false,
    }
}

/// Whether a dial failed because the peer speaks none of the offered protocols: TLS alert 120
/// (`no_application_protocol`).
pub fn refused_alpn(e: &quinn::ConnectionError) -> bool {
    ended_on_alert(e, 120)
}

/// Whether a dial failed because the host has no certificate of a type this client offered:
/// TLS alert 40 (`handshake_failure`). A client that offers only ML-DSA-87 gets it from a host
/// that has no ML-DSA-87 certificate.
pub fn no_shared_certificate(e: &quinn::ConnectionError) -> bool {
    ended_on_alert(e, 40)
}

/// How long [`shows_mldsa87`] waits for the host's handshake.
const CERTIFICATE_PROBE: std::time::Duration = std::time::Duration::from_secs(3);

/// Whether the host at `remote` holds an ML-DSA-87 certificate: a handshake that offers only
/// ML-DSA-87, presents no certificate and sends nothing.
/// `None` when the host gave no answer that tells.
pub async fn shows_mldsa87(remote: std::net::SocketAddr) -> Option<bool> {
    let only = [rustls::SignatureScheme::ML_DSA_87];
    let verify = crate::tls::PinVerify::new(None).offering(&only);
    let cfg = client_config(verify, None, &[super::v2::registry::ALPN]).ok()?;
    let socket = std::net::UdpSocket::bind(client_bind(remote.ip())).ok()?;
    let mut ep = quinn::Endpoint::new(
        endpoint_config(None),
        None,
        socket,
        quinn::default_runtime()?,
    )
    .ok()?;
    ep.set_default_client_config(cfg);
    let dial = ep.connect(remote, "punktfunk").ok()?;
    let shows = match tokio::time::timeout(CERTIFICATE_PROBE, dial).await {
        Ok(Ok(conn)) => {
            // Code 0 before any stream is a probe to the host, not a client.
            conn.close(0u32.into(), b"certificate read");
            Some(true)
        }
        Ok(Err(e)) if no_shared_certificate(&e) => Some(false),
        _ => None,
    };
    let _ = tokio::time::timeout(std::time::Duration::from_millis(300), ep.wait_idle()).await;
    shows
}

/// The ALPN a connection settled on, `None` before the handshake or without one.
pub fn negotiated_alpn(conn: &quinn::Connection) -> Option<Vec<u8>> {
    conn.handshake_data()?
        .downcast::<quinn::crypto::rustls::HandshakeData>()
        .ok()?
        .protocol
}

/// Minimal error plumbing without pulling anyhow into punktfunk-core's public API.
pub mod anyhow_result {
    pub type Result<T> = std::result::Result<T, Error>;
    #[derive(Debug)]
    pub struct Error(String);
    impl Error {
        pub fn msg(s: String) -> Self {
            Error(s)
        }
    }
    impl std::fmt::Display for Error {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.0)
        }
    }
    impl std::error::Error for Error {}
    impl From<std::io::Error> for Error {
        fn from(e: std::io::Error) -> Self {
            Error(e.to_string())
        }
    }
}

/// Accept any client cert, but verify the handshake signature. Possession of the
/// key is what makes [`peer_fingerprint`] meaningful; pairing is application-layer.
#[derive(Debug)]
struct AcceptAnyClientCert;

impl rustls::server::danger::ClientCertVerifier for AcceptAnyClientCert {
    fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] {
        &[]
    }

    fn client_auth_mandatory(&self) -> bool {
        false
    }

    fn verify_client_cert(
        &self,
        _end_entity: &rustls::pki_types::CertificateDer<'_>,
        _intermediates: &[rustls::pki_types::CertificateDer<'_>],
        _now: rustls::pki_types::UnixTime,
    ) -> std::result::Result<rustls::server::danger::ClientCertVerified, rustls::Error> {
        Ok(rustls::server::danger::ClientCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls::pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> std::result::Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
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
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &rustls::crypto::aws_lc_rs::default_provider().signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        rustls::crypto::aws_lc_rs::default_provider()
            .signature_verification_algorithms
            .supported_schemes()
    }
}

#[cfg(test)]
mod handshake_cost;

/// A host with a P-256 certificate and no ML-DSA-87 one, and that certificate's fingerprint.
#[cfg(test)]
pub(crate) fn host_without_mldsa87() -> (quinn::Endpoint, [u8; 32]) {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let (p256, p256_key) = generate_identity().unwrap();
    let chain = vec![CertificateDer::from_pem_slice(p256.as_bytes()).unwrap()];
    let key = PrivateKeyDer::from_pem_slice(p256_key.as_bytes()).unwrap();
    let provider = Arc::new(crate::tls::peer_provider());
    let mut tls = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    tls.alpn_protocols = vec![super::v2::registry::ALPN.to_vec()];
    let quic = quinn::crypto::rustls::QuicServerConfig::try_from(tls).unwrap();
    let cfg = quinn::ServerConfig::with_crypto(Arc::new(quic));
    let host = quinn::Endpoint::server(cfg, "127.0.0.1:0".parse().unwrap()).unwrap();
    (host, fingerprint_of_pem(&p256).unwrap())
}

#[cfg(test)]
mod tests {
    use crate::quic::endpoint;

    use crate::quic::v2::registry::ALPN;
    use crate::tls::PinVerify;
    use rustls::SignatureScheme::ML_DSA_87;
    use std::sync::{Arc, Mutex};

    /// A loopback host serving a P-256 and an ML-DSA-87 certificate, and their fingerprints.
    fn two_cert_host() -> (quinn::Endpoint, [[u8; 32]; 2]) {
        let (p256, p256_key) = endpoint::generate_identity().unwrap();
        let (pq, pq_key) = endpoint::generate_identity_mldsa87().unwrap();
        let fps = [&p256, &pq].map(|c| endpoint::fingerprint_of_pem(c).unwrap());
        let certs = crate::tls::HostCerts::from_pem((&p256, &p256_key), (&pq, &pq_key)).unwrap();
        let idle = endpoint::DEFAULT_IDLE_TIMEOUT;
        let cfg = super::server_config(Arc::new(certs), idle, &[ALPN]).unwrap();
        let addr = "127.0.0.1:0".parse().unwrap();
        (quinn::Endpoint::server(cfg, addr).unwrap(), fps)
    }

    /// Dial `host` with `verify` and `identity`; the client certificate the host saw.
    async fn dial(
        host: &quinn::Endpoint,
        verify: PinVerify,
        identity: Option<(&str, &str)>,
    ) -> Option<[u8; 32]> {
        let cfg = super::client_config(verify, identity, &[ALPN]).unwrap();
        let client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = host.local_addr().unwrap();
        let host = host.clone();
        let accept = tokio::spawn(async move { host.accept().await?.await.ok() });
        let _conn = client
            .connect_with(cfg, addr, "punktfunk")
            .unwrap()
            .await
            .unwrap();
        endpoint::peer_fingerprint(&accept.await.unwrap().expect("the host side connects"))
    }

    /// A client as shipped offers ML-DSA-87 beside ECDSA P-256 and pins the P-256 certificate.
    /// It still gets that one, so its pin holds.
    #[tokio::test]
    async fn a_client_offering_ecdsa_p256_gets_the_p256_certificate() {
        use rustls::client::danger::ServerCertVerifier as _;
        let (host, [p256, _]) = two_cert_host();
        let seen = Arc::new(Mutex::new(None));
        let verify = PinVerify::with_observed(Some(p256), seen.clone());
        assert!(verify.supported_verify_schemes().contains(&ML_DSA_87));
        dial(&host, verify, None).await;
        assert_eq!(*seen.lock().unwrap(), Some(p256));
    }

    #[tokio::test]
    async fn a_client_offering_only_mldsa87_gets_the_mldsa87_certificate() {
        let (host, [_, pq]) = two_cert_host();
        let seen = Arc::new(Mutex::new(None));
        let verify = PinVerify::with_observed(Some(pq), seen.clone()).offering(&[ML_DSA_87]);
        dial(&host, verify, None).await;
        assert_eq!(*seen.lock().unwrap(), Some(pq));
    }

    /// A host with no ML-DSA-87 certificate fails the handshake of a client
    /// that offers only ML-DSA-87, and the client can tell that from a wrong pin.
    #[tokio::test]
    async fn a_host_without_mldsa87_reads_as_an_older_host() {
        let (host, name) = super::host_without_mldsa87();
        let addr = host.local_addr().unwrap();
        let accept = host.clone();
        tokio::spawn(async move {
            while let Some(incoming) = accept.accept().await {
                let _ = incoming.await;
            }
        });
        let dial = |verify: PinVerify| async move {
            let cfg = super::client_config(verify, None, &[ALPN]).unwrap();
            let client = quinn::Endpoint::client("127.0.0.1:0".parse().unwrap()).unwrap();
            client.connect_with(cfg, addr, "punktfunk").unwrap().await
        };
        let pq_only = PinVerify::new(Some([7; 32])).offering(&[ML_DSA_87]);
        let failed = dial(pq_only).await.expect_err("no certificate in common");
        assert!(endpoint::no_shared_certificate(&failed), "{failed:?}");
        assert!(dial(PinVerify::new(Some(name))).await.is_ok());
        let wrong_pin = dial(PinVerify::new(Some([7; 32]))).await.unwrap_err();
        assert!(
            !endpoint::no_shared_certificate(&wrong_pin),
            "{wrong_pin:?}"
        );
    }

    /// The certificate read tells a host with an ML-DSA-87 certificate from one without.
    #[tokio::test]
    async fn the_certificate_read_tells_a_host_with_mldsa87_from_an_older_one() {
        let serve = |host: quinn::Endpoint| {
            let addr = host.local_addr().unwrap();
            tokio::spawn(async move {
                while let Some(incoming) = host.accept().await {
                    let _ = incoming.await;
                }
            });
            addr
        };
        let newer = serve(two_cert_host().0);
        let older = serve(super::host_without_mldsa87().0);
        assert_eq!(endpoint::shows_mldsa87(newer).await, Some(true));
        assert_eq!(endpoint::shows_mldsa87(older).await, Some(false));
    }

    /// The host checks an ML-DSA-87 client's handshake signature and fingerprints its leaf. That
    /// client offers only ML-DSA-87, so it gets, and pins, the host's ML-DSA-87 certificate.
    #[tokio::test]
    async fn the_host_fingerprints_an_mldsa87_client_certificate() {
        let (host, [_, pq]) = two_cert_host();
        let (cert, key) = endpoint::generate_identity_mldsa87().unwrap();
        let seen = dial(&host, PinVerify::new(Some(pq)), Some((&cert, &key))).await;
        assert_eq!(seen, Some(endpoint::fingerprint_of_pem(&cert).unwrap()));
    }

    #[test]
    fn fingerprint_is_sha256_of_der() {
        let a = endpoint::cert_fingerprint(b"cert-a");
        assert_eq!(a, endpoint::cert_fingerprint(b"cert-a"));
        assert_ne!(a, endpoint::cert_fingerprint(b"cert-b"));
    }

    /// The host's layout: `0.0.0.0:P` and `[::]:P` bound at once, each hearing its own family.
    #[test]
    fn a_host_binds_both_families_on_one_port() {
        use std::net::{Ipv6Addr, UdpSocket};
        let test = "a_host_binds_both_families_on_one_port";
        let Some(v6) = crate::quic::test_util::loopback_v6(test) else {
            return;
        };
        let four = super::bind_host_udp("0.0.0.0:0".parse().unwrap()).unwrap();
        let port = four.local_addr().unwrap().port();
        let six = super::bind_host_udp((Ipv6Addr::UNSPECIFIED, port).into()).unwrap();
        assert!(socket2::SockRef::from(&six).only_v6().unwrap());
        let wait = Some(std::time::Duration::from_secs(2));
        four.set_read_timeout(wait).unwrap();
        six.set_read_timeout(wait).unwrap();
        // The IPv4 datagram goes first: an IPv6 socket that heard IPv4 would read it first.
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.send_to(b"four", ("127.0.0.1", port)).unwrap();
        let peer6 = UdpSocket::bind((v6, 0)).unwrap();
        peer6.send_to(b"six", (v6, port)).unwrap();
        let mut buf = [0u8; 8];
        let (n, from) = four.recv_from(&mut buf).unwrap();
        assert_eq!(
            (&buf[..n], from),
            (&b"four"[..], peer.local_addr().unwrap())
        );
        let (n, from) = six.recv_from(&mut buf).unwrap();
        assert_eq!(
            (&buf[..n], from),
            (&b"six"[..], peer6.local_addr().unwrap())
        );
    }

    #[test]
    fn absurd_idle_timeout_is_clamped_not_a_panic() {
        let _ = super::stream_transport_idle(std::time::Duration::MAX, None);
        let _ = super::stream_transport_idle(std::time::Duration::ZERO, None);
    }

    /// No unidirectional stream, no bidirectional one past the cap, no unread bytes past the
    /// window. Credit past a limit comes only from the host reading, which it never does here,
    /// so an open or write that does not resolve at once never will.
    #[tokio::test]
    async fn a_client_cannot_open_or_fill_past_the_host_limits() {
        use tokio::time::timeout;
        let (_server_ep, _client_ep, _host_conn, conn) =
            crate::quic::test_util::connect_pair().await;
        let stuck = std::time::Duration::from_millis(50);
        assert!(timeout(stuck, conn.open_uni()).await.is_err());
        let mut streams = Vec::new();
        for _ in 0..super::HOST_MAX_BIDI_STREAMS {
            streams.push(timeout(stuck, conn.open_bi()).await.unwrap().unwrap());
        }
        assert!(timeout(stuck, conn.open_bi()).await.is_err());
        let chunk = vec![0u8; 64 * 1024];
        let mut sent = 0;
        for (send, _) in &mut streams {
            let before = sent;
            while let Ok(Ok(n)) = timeout(stuck, send.write(&chunk)).await {
                sent += n;
            }
            if sent == before {
                break;
            }
        }
        assert_eq!(sent, super::HOST_RECEIVE_WINDOW as usize);
    }

    /// The client asks the host for prompt ACKs and the host takes the request. The host asks
    /// nothing back, so the client keeps quinn's own ACK pacing.
    #[tokio::test]
    async fn the_client_asks_the_host_for_prompt_acks() {
        use std::time::Duration;
        let (_server_ep, _client_ep, host_conn, conn) =
            crate::quic::test_util::connect_pair().await;
        let t0 = std::time::Instant::now();
        while host_conn.stats().frame_rx.ack_frequency == 0 && t0.elapsed() < Duration::from_secs(5)
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(conn.stats().frame_tx.ack_frequency >= 1);
        assert!(host_conn.stats().frame_rx.ack_frequency >= 1);
        assert_eq!(host_conn.stats().frame_tx.ack_frequency, 0);
        assert_eq!(conn.stats().frame_rx.ack_frequency, 0);
    }

    /// How long one lone datagram waits for its ACK, each way, on a quiet loopback connection.
    /// The host → client wait keeps quinn's 25 ms delay; client → host is the 2 ms request.
    #[tokio::test]
    #[ignore = "measurement: prints wall-clock ACK waits"]
    async fn a_lone_client_packet_is_acked_within_the_requested_delay() {
        use std::time::{Duration, Instant};
        async fn ack_wait(sender: &quinn::Connection) -> Duration {
            let acks = sender.stats().frame_rx.acks;
            let t0 = Instant::now();
            sender.send_datagram(vec![0u8].into()).unwrap();
            while sender.stats().frame_rx.acks == acks && t0.elapsed() < Duration::from_secs(1) {
                tokio::task::yield_now().await;
            }
            t0.elapsed()
        }
        let (_server_ep, _client_ep, host_conn, conn) =
            crate::quic::test_util::connect_pair().await;
        // Let MTU discovery and the handshake's tail settle, so each datagram flies alone.
        for c in [&conn, &host_conn] {
            ack_wait(c).await;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        for _ in 0..5 {
            let up = ack_wait(&conn).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            let down = ack_wait(&host_conn).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            println!("client → host ACK wait {up:?}, host → client {down:?}");
        }
    }

    /// Loopback MTU is 64 KiB, so only endpoint config can cap the search.
    /// Server-jumbo / client-stock must settle at 1472; a jumbo client must reach the
    /// sealed jumbo datagram, from a forced or an untouched server. Sets process env:
    /// run ignored, `--test-threads=1`.
    #[tokio::test]
    #[ignore = "measurement: sets process env and takes ~15 s of wall clock"]
    // `set_var` is unsafe in edition 2024; this ignored test is the single-threaded
    // env-knob case documented on the fn.
    #[allow(unsafe_code)]
    async fn mtu_discovery_climbs_only_as_high_as_the_peer_advertises() {
        async fn climb(server_jumbo: bool, client_jumbo: bool) -> (u16, u128) {
            let set = |on: bool| {
                // SAFETY: this `#[ignore]`d measurement is documented above to run alone with
                // `--test-threads=1`, so no concurrent thread reads or writes the environment.
                unsafe {
                    if on {
                        std::env::set_var("PUNKTFUNK_JUMBO", "1");
                    } else {
                        std::env::remove_var("PUNKTFUNK_JUMBO");
                    }
                }
            };
            set(server_jumbo);
            let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
            let addr = server.local_addr().unwrap();
            set(client_jumbo);
            let client = endpoint::client_insecure().unwrap();
            set(false);
            let accept = tokio::spawn(async move {
                let incoming = server.accept().await.expect("incoming");
                let conn = incoming.await.expect("host side connects");
                (server, conn)
            });
            let client_conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
            let (_server_ep, host_conn) = accept.await.unwrap();
            // Probes ride `poll_transmit`; a stream write is what starts the search.
            let mut s = host_conn.open_uni().await.unwrap();
            s.write_all(b"go").await.unwrap();
            let want = crate::config::sealed_datagram_bytes(crate::config::jumbo_shard_payload_for(
                9000,
                std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED),
            )) as u16;
            let t0 = std::time::Instant::now();
            let mut mtu = host_conn.stats().path.current_mtu;
            while t0.elapsed() < std::time::Duration::from_secs(6) && mtu < want {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                mtu = host_conn.stats().path.current_mtu;
            }
            let elapsed = t0.elapsed().as_millis();
            drop(client_conn);
            drop(client);
            (mtu, elapsed)
        }

        let (capped, _) = climb(true, false).await;
        println!("leg A (server opted in, client not): settled at {capped} B UDP payload");
        assert_eq!(
            capped, 1472,
            "a peer that advertises the stock max_udp_payload_size caps the search at 1472 — \
             the whole point of raising it on the client endpoint"
        );

        let (grown, ms) = climb(true, true).await;
        println!("leg B (both opted in): reached {grown} B UDP payload in {ms} ms");
        assert!(
            grown >= 8972,
            "both sides opted in, loopback MTU is 64 KiB — discovery should reach the sealed \
             jumbo datagram, got {grown}"
        );

        let (auto, ms) = climb(false, true).await;
        println!("leg C (server untouched, client jumbo): reached {auto} B UDP payload in {ms} ms");
        assert!(
            auto >= 8972,
            "a server with no override probes as high as the client advertises, got {auto}"
        );
    }
}
