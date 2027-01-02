//! The browser plane: a WebTransport endpoint for `clients/web`
//! (`design/web-client-implementation-plan.md` Phase 1). Datagrams carry media, one bidirectional
//! stream carries control, and additional bidirectional streams carry clipboard fetches — the same
//! split the native plane uses, because WebTransport *is* QUIC and a browser cannot open ours.
//!
//! **Off unless asked for** (`--webtransport` / `PUNKTFUNK_WEBTRANSPORT=1`), the stance
//! `--gamestream` takes: a new externally-reachable transport does not appear on an upgrade.
//!
//! This plane mints its OWN ECDSA P-384 certificate, valid 13 days, and rotates it.
//! `serverCertificateHashes` refuses anything over two weeks, and the native identity
//! ([`crate::identity`]) is deliberately the opposite — long-lived, because clients pin it. The
//! key is never written to disk: minted at start-up, held in memory, replaced on rotation. No
//! browser gets a P-256 plane certificate; one that refuses P-384 takes the page server's bridge.
//!
//! [`published`] feeds an UNAUTHENTICATED management route, because a browser that has never
//! paired holds no client certificate. That route proves nothing to a first-time browser —
//! substitute both hash and certificate and it connects to you. PAKE pairing over the control
//! stream is what proves the peer, and it does not need the transport authenticated. A browser
//! that has already paired gets more: [`CertAttestation`] chains this plane's throwaway
//! certificate back to the host keys it pinned.

mod datagrams;
pub(crate) mod mgmt;
mod session;

pub(crate) use datagrams::WebTransportPlane;

use anyhow::{Context, Result};
use std::net::SocketAddr;
use std::sync::{Arc, RwLock};
use std::time::{Duration, SystemTime};
use wtransport::{Endpoint, Identity, ServerConfig};

/// Default listen port. Distinct from the native plane's 9777: this one speaks HTTP/3, and a
/// browser and a native client can be connected at the same time.
pub const DEFAULT_PORT: u16 = pf_host_config::listen::BROWSER_PORT;

/// Certificate lifetime. The spec's ceiling is two weeks and it is a hard refusal, so 13 days
/// leaves a day of margin for a client whose clock runs fast.
const VALIDITY_DAYS: u32 = 13;

/// Rotate a day before expiry, so a browser that fetched the hash a moment ago still finds the
/// certificate that hash names.
const ROTATE_AFTER: Duration = Duration::from_secs((VALIDITY_DAYS as u64 - 1) * 24 * 60 * 60);

/// What a browser needs before it can dial: the port, the hash to pin, and when that stops being
/// true. Published for the management route; contains nothing secret — a certificate hash is
/// learned by anyone who connects.
#[derive(Clone, Debug)]
pub struct Published {
    pub port: u16,
    /// Lowercase hex SHA-256 of the leaf DER, the form `serverCertificateHashes` wants.
    pub cert_hash: String,
    /// Unix seconds. A client past this must re-fetch before dialling.
    pub expires_at: u64,
    /// Proof that this plane belongs to the host a browser paired with.
    pub attestation: CertAttestation,
}

/// The long-lived host keys vouching for this plane's throwaway certificate.
///
/// A browser pins durable host keys at pairing, but this plane's certificate is deliberately
/// ephemeral and cannot be pinned across restarts. So each host key signs the hash instead, and
/// a paired browser checks the chain — hash a certificate, compare with its pin, verify the
/// signature — before it dials. Unpaired browsers ignore all of it, as they must: nothing here
/// authorises anything, and PAKE is still what proves the peer.
///
/// Signatures are hex and certificates base64 DER. Every attestation signs
/// [`punktfunk_core::tls::PLANE_ATTESTATION_CONTEXT`] + [`Published::cert_hash`], and
/// [`punktfunk_core::tls::verify_plane_attestation`] checks each.
#[derive(Clone, Debug)]
pub struct CertAttestation {
    /// The P-256 identity's ECDSA-SHA256 signature, ASN.1 DER: what every browser paired before
    /// the browser key pins.
    pub cert_hash_sig: String,
    /// The P-256 identity's certificate.
    pub host_cert_der: String,
    /// The browser key's ECDSA-P384-SHA384 signature, ASN.1 DER.
    pub browser_sig: String,
    /// The browser key's certificate.
    pub browser_cert_der: String,
    /// The ML-DSA-87 identity's signature.
    pub mldsa_sig: String,
    /// The ML-DSA-87 identity's certificate.
    pub mldsa_cert_der: String,
    /// The P-256 identity's ECDSA-SHA256 signature, ASN.1 DER, over
    /// [`punktfunk_core::tls::plane_rollover_message`] of the two certificates above: the
    /// statement a browser that pins the P-256 identity moves its pin on.
    pub rollover_sig: String,
}

/// A host key that signs for the plane, with the certificate a browser checks it by.
struct Signer {
    key: Arc<dyn rustls::sign::SigningKey>,
    der: Vec<u8>,
}

impl Signer {
    fn from_pem(cert_pem: &str, key_pem: &str) -> Result<Self> {
        use rustls::pki_types::{pem::PemObject as _, CertificateDer, PrivateKeyDer};
        let der = CertificateDer::from_pem_slice(cert_pem.as_bytes()).context("certificate")?;
        let key = PrivateKeyDer::from_pem_slice(key_pem.as_bytes()).context("private key")?;
        let key = punktfunk_core::tls::peer_provider()
            .key_provider
            .load_private_key(key)
            .context("load the private key")?;
        Ok(Self {
            key,
            der: der.to_vec(),
        })
    }

    /// Lowercase hex of this key's signature over `msg`: ECDSA in ASN.1 DER, P-256 with SHA-256
    /// and P-384 with SHA-384, or ML-DSA-87.
    fn sign(&self, msg: &[u8]) -> Result<String> {
        use rustls::SignatureScheme as S;
        let schemes = [
            S::ECDSA_NISTP256_SHA256,
            S::ECDSA_NISTP384_SHA384,
            S::ML_DSA_87,
        ];
        let signer = (self.key.choose_scheme(&schemes)).context("a plane key's scheme")?;
        Ok(hex::encode(signer.sign(msg).context("sign")?))
    }

    fn cert_b64(&self) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::STANDARD.encode(&self.der)
    }
}

/// The keys that attest a plane: the identity's P-256 and ML-DSA-87 keys, and the browser key.
struct Attesters {
    p256: Signer,
    browser: Signer,
    mldsa: Signer,
}

impl Attesters {
    /// `browser` is the browser key's PEM pair ([`crate::identity::browser_key`]).
    fn new(ident: &crate::identity::NativeIdentity, browser: (&str, &str)) -> Result<Self> {
        Ok(Self {
            p256: Signer::from_pem(&ident.cert_pem, &ident.key_pem).context("P-256 identity")?,
            browser: Signer::from_pem(browser.0, browser.1).context("browser key")?,
            mldsa: Signer::from_pem(&ident.mldsa_cert_pem, &ident.mldsa_key_pem)
                .context("ML-DSA-87 identity")?,
        })
    }

    /// Every key's signature over `cert_hash`, and the P-256 identity's rollover statement.
    fn attest(&self, cert_hash: &str) -> Result<CertAttestation> {
        use punktfunk_core::tls::{
            cert_fingerprint, plane_rollover_message, PLANE_ATTESTATION_CONTEXT,
        };
        let msg = format!("{PLANE_ATTESTATION_CONTEXT}{cert_hash}");
        let rollover = plane_rollover_message(
            &cert_fingerprint(&self.browser.der),
            &cert_fingerprint(&self.mldsa.der),
        );
        Ok(CertAttestation {
            cert_hash_sig: self.p256.sign(msg.as_bytes())?,
            host_cert_der: self.p256.cert_b64(),
            browser_sig: self.browser.sign(msg.as_bytes())?,
            browser_cert_der: self.browser.cert_b64(),
            mldsa_sig: self.mldsa.sign(msg.as_bytes())?,
            mldsa_cert_der: self.mldsa.cert_b64(),
            rollover_sig: self.p256.sign(&rollover)?,
        })
    }
}

/// Everything the plane needs to serve a browser.
///
/// A struct rather than six positional arguments through three call layers: half of them are
/// `Vec<String>` or `bool`, and a transposed pair would compile.
#[derive(Clone)]
pub struct Plane {
    pub bind: SocketAddr,
    /// Subject alternative names for the minted certificate — the addresses a browser may dial.
    pub sans: Vec<String>,
    /// Empty means any. See [`origin_allowed`].
    pub origins: Vec<String>,
    /// The long-lived host identity, which signs each minted certificate's hash.
    pub identity: crate::identity::NativeIdentity,
    pub pairing: std::sync::Arc<crate::native_pairing::NativePairing>,
    /// The native plane's flag, honoured identically here: off, a browser streams without
    /// proving anything, which is what `serve --open` asks for.
    pub require_pairing: bool,
}

/// A plane bound to one certificate. Sessions need the hash of the certificate *this* endpoint
/// presents, and a rotation replaces the endpoint — so it is captured here rather than read back
/// from [`published`], which would race the swap.
struct Serving {
    plane: Plane,
    /// Raw SHA-256 of the leaf DER. The SPAKE2 host identity and the channel binding both.
    cert_hash: [u8; 32],
    /// This plane's pairing clocks, the native plane's rule. SPAKE2 caps a ceremony at one online
    /// guess; these cap the ceremonies.
    pairing_clocks: crate::native::PairingClocks,
    /// The native plane's capturer, injector, mic and pairing store: an admitted browser runs
    /// the same session on the same state, which is why this plane is spawned from there.
    host: crate::native::SessionHost,
}

static PUBLISHED: RwLock<Option<Published>> = RwLock::new(None);

/// The live certificate's details, or `None` when the plane is not running.
pub fn published() -> Option<Published> {
    PUBLISHED.read().ok().and_then(|g| g.clone())
}

/// Stop advertising. The route answers 404 again, which is what a caller should see when the
/// plane is not listening.
fn withdraw() {
    if let Ok(mut g) = PUBLISHED.write() {
        *g = None;
    }
}

/// Mint a fresh short-lived ECDSA P-384 identity, valid from now for [`VALIDITY_DAYS`]. Returns
/// it with what a browser would need to dial it — the caller publishes that only once the
/// endpoint is actually bound, so the route never advertises a plane that is not listening.
fn mint(port: u16, sans: &[String], attesters: &Attesters) -> Result<(Identity, Published)> {
    let lifetime = Duration::from_secs(u64::from(VALIDITY_DAYS) * 24 * 60 * 60);
    let key = rcgen::KeyPair::generate_for(&rcgen::PKCS_ECDSA_P384_SHA384)
        .context("generate the WebTransport key")?;
    let mut params = rcgen::CertificateParams::new(sans.to_vec()).context("WebTransport SANs")?;
    let now = SystemTime::now();
    params.not_before = now.into();
    params.not_after = (now + lifetime).into();
    let cert = params
        .self_signed(&key)
        .context("mint the WebTransport identity")?;
    let leaf = wtransport::tls::Certificate::from_der(cert.der().to_vec())
        .context("read back the WebTransport certificate")?;
    let cert_hash = hex::encode(leaf.hash().as_ref());
    let identity = Identity::new(
        wtransport::tls::CertificateChain::single(leaf),
        wtransport::tls::PrivateKey::from_der_pkcs8(key.serialize_der()),
    );
    let expires_at = (now + lifetime)
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    tracing::info!(
        port,
        cert_hash = %cert_hash,
        validity_days = VALIDITY_DAYS,
        "WebTransport identity minted (in memory, never persisted)"
    );
    let attestation = attesters
        .attest(&cert_hash)
        .context("attest the WebTransport certificate")?;
    Ok((
        identity,
        Published {
            port,
            cert_hash,
            expires_at,
            attestation,
        },
    ))
}

/// Run the plane until the process ends, re-minting the identity as it ages out.
///
/// A rotation swaps the certificate on the bound endpoint: live sessions keep the one they
/// authenticated against, new ones get the new one. A rebind would fail while any session
/// still holds the socket. The browser key is loaded here, and minted on the plane's first
/// start, so a host that never runs the plane holds none.
///
/// `sem` is the native plane's session pool. A browser takes a slot from it like any client, so
/// `max_concurrent` means what it says whichever carrier the sessions arrive on. `unadmitted`
/// outlives each rotation's accept loop.
pub(crate) async fn serve(
    plane: Plane,
    host: crate::native::SessionHost,
    sem: Arc<tokio::sync::Semaphore>,
    unadmitted: Arc<Unadmitted>,
) -> Result<()> {
    let port = plane.bind.port();
    let (browser_cert, browser_key) = crate::identity::browser_key().context("the browser key")?;
    let attesters = Attesters::new(&plane.identity, (&browser_cert, &browser_key))
        .context("load the keys that attest the browser plane")?;
    let mut bound = None;
    loop {
        let (identity, publish) = mint(port, &plane.sans, &attesters)?;
        // Sessions bind to this exact certificate, so a rotation cannot leave one authenticating
        // against a hash the peer never saw.
        let cert_hash = <[u8; 32] as hex::FromHex>::from_hex(&publish.cert_hash)
            .context("the minted certificate hash is not 32 hex bytes")?;
        // Windows leaves an IPv6 socket v6-only, so `[::]` alone never hears an IPv4 browser.
        let config = match plane.bind {
            SocketAddr::V6(v6) => ServerConfig::builder()
                .with_bind_address_v6(v6, wtransport::config::Ipv6DualStackConfig::Allow),
            v4 => ServerConfig::builder().with_bind_address(v4),
        }
        .with_custom_transport(identity, plane_transport())
        // A browser tab that is throttled in the background must not look like a dead peer.
        .keep_alive_interval(Some(Duration::from_secs(3)))
        .build();
        // Bind first, publish second. The other order leaves the route advertising a hash for a
        // plane that never came up, which reads as the API lying.
        let endpoint = match &bound {
            None => Endpoint::server(config)
                .context("bind the WebTransport endpoint")
                .map(|e| &*bound.insert(e)),
            Some(endpoint) => endpoint
                .reload_config(config, false)
                .context("swap the WebTransport certificate")
                .map(|()| endpoint),
        };
        let endpoint = match endpoint {
            Ok(endpoint) => endpoint,
            Err(e) => {
                withdraw();
                return Err(e);
            }
        };
        if let Ok(mut g) = PUBLISHED.write() {
            *g = Some(publish);
        }
        let bind = plane.bind;
        tracing::info!(%bind, "WebTransport plane listening");
        let serving = Arc::new(Serving {
            plane: plane.clone(),
            cert_hash,
            pairing_clocks: Default::default(),
            host: host.clone(),
        });
        // Accept until the certificate is due for replacement, then fall out and re-mint.
        tokio::select! {
            _ = accept_loop(endpoint, serving, sem.clone(), unadmitted.clone()) => {}
            () = tokio::time::sleep(ROTATE_AFTER) => {
                tracing::info!("WebTransport certificate due for rotation");
            }
        }
    }
}

/// The plane for the life of the process, or on a seat host as the box says ([`follow_box`]).
/// Its [`Unadmitted`] pool lasts as long.
pub(crate) async fn run(
    plane: Plane,
    host: crate::native::SessionHost,
    sem: Arc<tokio::sync::Semaphore>,
) {
    let unadmitted = Arc::new(Unadmitted::default());
    if pf_paths::seat::role().is_seat_host() {
        return follow_box(plane, host, sem, unadmitted).await;
    }
    let bind = plane.bind;
    if let Err(e) = serve(plane, host, sem, unadmitted).await {
        tracing::error!(%bind, error = %e, "WebTransport plane stopped");
    }
}

/// How often a seat host reads the box's Seat defaults.
const FOLLOW_EVERY: Duration = Duration::from_secs(1);

/// How long a seat's plane waits to bind again: its last sessions may still hold the port.
const REBIND_AFTER: Duration = Duration::from_secs(5);

/// A seat host's plane: up while the box streams to browsers, under the box's origins, and closed
/// once it stops, so a seat that was running when the switch moved follows it within seconds. A
/// seat host the box wrote no Seat defaults for follows its own switch. Live sessions outlast a
/// close.
async fn follow_box(
    base: Plane,
    host: crate::native::SessionHost,
    sem: Arc<tokio::sync::Semaphore>,
    unadmitted: Arc<Unadmitted>,
) {
    let mut up: Option<(Vec<String>, tokio::task::JoinHandle<()>)> = None;
    let mut retry_at = tokio::time::Instant::now();
    let mut tick = tokio::time::interval(FOLLOW_EVERY);
    loop {
        tick.tick().await;
        let want = wanted_origins(
            pf_host_config::seat_defaults::of_box(),
            pf_host_config::config(),
        )
        .filter(|origins| is_confined(base.require_pairing, origins));
        if let Some((origins, task)) = &up {
            if !task.is_finished() && want.as_ref() == Some(origins) {
                continue;
            }
        }
        if let Some((_, task)) = up.take() {
            if task.is_finished() {
                retry_at = tokio::time::Instant::now() + REBIND_AFTER;
            } else {
                tracing::info!(bind = %base.bind, "seat browser plane closed: the box's browser streaming changed");
            }
            task.abort();
            // Awaited before the withdraw: a task still running could publish after it.
            let _ = task.await;
            withdraw();
        }
        let Some(origins) = want else { continue };
        if tokio::time::Instant::now() < retry_at {
            continue;
        }
        let plane = Plane {
            origins: origins.clone(),
            ..base.clone()
        };
        let (host, sem, bind) = (host.clone(), sem.clone(), plane.bind);
        let unadmitted = unadmitted.clone();
        let task = tokio::spawn(async move {
            if let Err(e) = serve(plane, host, sem, unadmitted).await {
                tracing::warn!(%bind, error = %e, "seat browser plane did not bind");
            }
        });
        up = Some((origins, task));
    }
}

/// The origins a seat's plane serves, or `None` while it should be closed: the box's Seat
/// defaults when it wrote them, else the seat host's own switch.
fn wanted_origins(
    defaults: Option<pf_host_config::seat_defaults::SeatDefaults>,
    own: &pf_host_config::HostConfig,
) -> Option<Vec<String>> {
    match defaults {
        Some(d) => d.browser.then_some(d.browser_origins),
        None => own.webtransport.then(|| own.webtransport_origins.clone()),
    }
}

/// Unidirectional streams a browser may open: HTTP/3 needs three, and the page opens none.
const UNI_STREAMS: u32 = 16;

/// Bytes a new connection may have unacknowledged. Video is QUIC datagrams here, so this window
/// limits its rate: quinn's ten packets hold the opening rate on no path with a round trip.
/// 250 kB is 20 Mbit/s for 100 ms.
const OPENING_WINDOW: u64 = 250_000;

/// The plane's QUIC settings: the native plane's limits on what one browser, admitted or not,
/// can make the host hold unread, and a congestion window that opens at [`OPENING_WINDOW`].
fn plane_transport() -> wtransport::config::QuicTransportConfig {
    use punktfunk_core::quic::endpoint::{HOST_MAX_BIDI_STREAMS, HOST_RECEIVE_WINDOW};
    let mut congestion = quinn::congestion::CubicConfig::default();
    congestion.initial_window(OPENING_WINDOW);
    let mut t = wtransport::config::QuicTransportConfig::default();
    t.max_concurrent_uni_streams(UNI_STREAMS.into())
        .max_concurrent_bidi_streams(HOST_MAX_BIDI_STREAMS.into())
        .receive_window(HOST_RECEIVE_WINDOW.into())
        .congestion_controller_factory(Arc::new(congestion));
    t
}

/// Sessions one peer address may hold before admission.
const UNADMITTED_PER_ADDR: usize = 8;
/// Sessions the plane holds before admission, from every address together.
const UNADMITTED_TOTAL: usize = 64;

/// The plane's sessions before admission: the turns their accepts take, and their slots by
/// source. A slot is held from accept until the session is admitted, the console decides its
/// knock, it ends, or a full plane evicts it. The plane owns one for its whole life, across
/// certificate rotations and a seat's rebinds.
#[derive(Default)]
pub(crate) struct Unadmitted {
    slots: std::sync::Mutex<Slots>,
    turns: crate::native::accept::Turns,
}

/// Each source's waiting sessions, oldest first, with the sender that tells one it was evicted.
#[derive(Default)]
struct Slots {
    next: u64,
    by_source: std::collections::HashMap<
        std::net::IpAddr,
        std::collections::VecDeque<(u64, tokio::sync::oneshot::Sender<()>)>,
    >,
}

/// One session's place in [`Unadmitted`], given back when dropped.
pub(crate) struct UnadmittedSlot {
    pool: Arc<Unadmitted>,
    ip: std::net::IpAddr,
    seq: u64,
}

impl Unadmitted {
    /// A slot for a session from `ip`, with the receiver that reads `Ok` if a full plane evicts
    /// it later. `None` when that source holds [`UNADMITTED_PER_ADDR`], or the plane is full and
    /// no source holds two more than this one. Else a full plane evicts the oldest session of
    /// the source holding the most; among equals, the one whose oldest session is newest. A
    /// public IPv6 peer's source is its /64.
    fn take(
        self: &Arc<Self>,
        ip: std::net::IpAddr,
    ) -> Option<(UnadmittedSlot, tokio::sync::oneshot::Receiver<()>)> {
        let ip = punktfunk_core::provenance::limit_key(ip);
        let mut slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        let mine = slots.by_source.get(&ip).map_or(0, |q| q.len());
        if mine >= UNADMITTED_PER_ADDR {
            return None;
        }
        if slots.by_source.values().map(|q| q.len()).sum::<usize>() >= UNADMITTED_TOTAL {
            let (busiest, held) = slots
                .by_source
                .iter()
                .map(|(ip, q)| (*ip, q.len(), q.front().map(|(seq, _)| *seq)))
                .max_by_key(|&(_, len, head)| (len, head))
                .map(|(ip, len, _)| (ip, len))?;
            if mine + 1 >= held {
                return None;
            }
            let queue = slots.by_source.get_mut(&busiest)?;
            if let Some((_, evicted)) = queue.pop_front() {
                let _ = evicted.send(());
            }
        }
        let seq = slots.next;
        slots.next += 1;
        let (tx, rx) = tokio::sync::oneshot::channel();
        slots.by_source.entry(ip).or_default().push_back((seq, tx));
        let slot = UnadmittedSlot {
            pool: self.clone(),
            ip,
            seq,
        };
        Some((slot, rx))
    }

    /// Sessions waiting for admission, from every source.
    #[cfg(test)]
    fn held(&self) -> usize {
        let slots = self.slots.lock().unwrap_or_else(|p| p.into_inner());
        slots.by_source.values().map(|q| q.len()).sum()
    }
}

impl UnadmittedSlot {
    /// Give the slot back at admission. `false` when a full plane evicted this session first.
    pub(crate) fn admit(self) -> bool {
        self.release()
    }

    /// Take this session out of the pool, under the lock eviction takes. `false` if it was gone.
    fn release(&self) -> bool {
        let mut slots = self.pool.slots.lock().unwrap_or_else(|p| p.into_inner());
        let Some(queue) = slots.by_source.get_mut(&self.ip) else {
            return false;
        };
        let Some(at) = queue.iter().position(|(seq, _)| *seq == self.seq) else {
            return false;
        };
        queue.remove(at);
        if queue.is_empty() {
            slots.by_source.remove(&self.ip);
        }
        true
    }
}

impl Drop for UnadmittedSlot {
    fn drop(&mut self) {
        self.release();
    }
}

/// Accept browsers until the endpoint closes. A first contact is answered with Retry here. A
/// validated one takes an unadmitted slot and runs in a task of its own, its accept in the
/// plane's turns.
async fn accept_loop(
    endpoint: &Endpoint<wtransport::endpoint::endpoint_side::Server>,
    serving: Arc<Serving>,
    sem: Arc<tokio::sync::Semaphore>,
    unadmitted: Arc<Unadmitted>,
) {
    loop {
        // Arrivals can be ready back to back. This lets the worker's other tasks run between.
        tokio::task::consume_budget().await;
        let incoming = endpoint.accept().await;
        // As on the native plane: a source that has not shown it receives at its address gets a
        // Retry, not a task, so a spoofed-source flood cannot make this host amplify.
        if !incoming.remote_address_validated() {
            incoming.retry();
            continue;
        }
        let Some((slot, evicted)) = unadmitted.take(incoming.remote_address().ip()) else {
            tracing::debug!(peer = %incoming.remote_address(), "WebTransport session refused: too many not admitted yet");
            incoming.refuse();
            continue;
        };
        let accept = unadmitted.turns.off_workers(incoming);
        let serving = serving.clone();
        let sem = sem.clone();
        tokio::spawn(async move {
            // Admission drops the sender, which turns the first branch off.
            tokio::select! {
                biased;
                Ok(()) = evicted => tracing::debug!("WebTransport session evicted: the plane is full"),
                ended = session(accept, &serving, sem, slot) => if let Err(e) = ended {
                    tracing::debug!(error = %e, "WebTransport session ended");
                },
            }
        });
    }
}

/// The page server and page a session came through. A page that is public and that nothing on
/// this host knows makes the session's knocks strict. Only an origin a record may keep
/// ([`crate::native_pairing::Via::of_record`]) can be familiar, so `null` and an origin cut to
/// fit are strict whatever their text reads as.
fn via(
    relay: crate::native_pairing::Relay,
    origin: Option<String>,
    serving: &Serving,
) -> crate::native_pairing::Via {
    let familiar = |o: &str| {
        crate::native_pairing::Via::of_record(o)
            && (local_origin(o)
                || serving.plane.origins.iter().any(|listed| listed == o)
                || serving.plane.pairing.knows_origin(o))
    };
    let unfamiliar_origin = origin.as_deref().is_some_and(|o| !familiar(o));
    crate::native_pairing::Via {
        relay,
        origin,
        unfamiliar_origin,
    }
}

/// An origin no public website has: a local file (a packaged TV app sends `file://`), or a host
/// that is a private address or a name no public zone holds. `null`, which any page can send from
/// a sandboxed frame, is not one.
fn local_origin(origin: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if scheme.eq_ignore_ascii_case("file") {
        return true;
    }
    let host = match rest.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => rest.split(':').next().unwrap_or_default(),
    };
    match host.parse() {
        Ok(ip) => {
            crate::native_pairing::classify_source(Some(ip))
                == crate::native_pairing::KnockSource::Lan
        }
        Err(_) => punktfunk_core::provenance::is_local_name(host),
    }
}

/// Is this page allowed to open a session?
///
/// WebTransport is **not** subject to CORS, so without this any page the user happens to have
/// open can reach the plane — the browser will not stop it. An empty allowlist (no
/// `webtransport_origins` set) means "anything"; the log line below is what tells an operator
/// which value to set.
///
/// A session with no `Origin` passes whatever the list says. A browser stamps the header on
/// every page's dial and no page can strip it, so the list still stops every hostile page; what
/// omits it is not a page — a packaged TV app, a native tool — and a client like that could
/// send any origin it chose, so refusing it keeps out nobody. Pairing is what admits a device.
fn origin_allowed(origin: Option<&str>, allowed: &[String]) -> bool {
    match origin {
        None => true,
        Some(o) => allowed.is_empty() || allowed.iter().any(|a| a == o),
    }
}

/// May this plane bind at all?
///
/// `serve --open` waives the device signature, so the origin list becomes the only thing between
/// the desktop and any page the user has open — and a page needs no certificate trust to dial,
/// because `serverCertificateHashes` never consults the trust store. Either choice alone is an
/// operator's to make. Together they are a machine any website can drive, and a startup refusal
/// is the honest answer: unpaired is what `--open` asked for, unreachable is not.
pub fn is_confined(require_pairing: bool, origins: &[String]) -> bool {
    require_pairing || !origins.is_empty()
}

/// One browser session, from an accept that ran in the plane's turns: check the origin, then
/// hand the connection to [`session::run`], which takes the session slot. `unadmitted` is held
/// until admission; the accept, the session request and its answer share one
/// [`session::HANDSHAKE_TIMEOUT`]. A debug build keeps Phase 1's `/echo` for the measurement
/// pages.
async fn session(
    accept: crate::native::accept::QuicAccept<
        Result<wtransport::endpoint::SessionRequest, wtransport::error::ConnectionError>,
    >,
    serving: &Arc<Serving>,
    sem: Arc<tokio::sync::Semaphore>,
    unadmitted: UnadmittedSlot,
) -> Result<()> {
    let deadline = tokio::time::Instant::now() + session::HANDSHAKE_TIMEOUT;
    let request = tokio::time::timeout_at(deadline, accept)
        .await
        .context("session request: handshake timeout")?
        .context("run the QUIC accept")?
        .context("await session request")?;
    // The peer picks `:path` and nothing upstream value-checks it, so control characters would
    // reach the log ring verbatim and let an unauthenticated peer forge log lines.
    let path: String = request
        .path()
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect();
    // Same treatment as `:path`: peer-chosen, and it reaches a log an operator reads back.
    let origin: Option<String> = request.origin().map(|o| {
        o.chars()
            .filter(|c| !c.is_control())
            .take(crate::native_pairing::Via::ORIGIN_CAP)
            .collect::<String>()
    });
    // A page server marks what it relays. Present at all, the session is strict.
    let relay = crate::native_pairing::Relay::from_header(
        request
            .headers()
            .get(punktfunk_core::provenance::CLIENT_ADDR_HEADER)
            .map(String::as_str),
    );
    if !origin_allowed(origin.as_deref(), &serving.plane.origins) {
        let _ = tokio::time::timeout_at(deadline, request.forbidden()).await;
        tracing::warn!(
            origin = origin.as_deref().unwrap_or("<none>"),
            "WebTransport session refused: origin not in PUNKTFUNK_WEBTRANSPORT_ORIGINS"
        );
        return Ok(());
    }
    let connection = tokio::time::timeout_at(deadline, request.accept())
        .await
        .context("accept session: handshake timeout")?
        .context("accept session")?;
    tracing::info!(
        path = %path,
        origin = origin.as_deref().unwrap_or("<none>"),
        "WebTransport session accepted"
    );

    // Phase 1's echo answers anyone with no slot and no timeout, so a release host has no such path.
    #[cfg(debug_assertions)]
    if path == "/echo" {
        return echo(connection).await;
    }
    // The management API for a page that cannot `fetch` the host: no streaming slot, no
    // handshake clock, its own caps (`mgmt`). Every request keeps the page server's relay mark.
    if path == "/mgmt" {
        if !unadmitted.admit() {
            return Ok(());
        }
        return mgmt::serve(connection, serving, relay).await;
    }

    // An older page dials `/stream` on `punktfunk/1`. It reads a refusal in that framing.
    if path != "/pf2" {
        let reason = punktfunk_core::reject::RejectReason::WireVersionMismatch;
        refuse_older_page(&connection, reason.close_code(), OLDER_PAGE).await;
        connection.close(
            wtransport::VarInt::from_u32(reason.close_code()),
            OLDER_PAGE.as_bytes(),
        );
        tracing::info!(path = %path, "punktfunk/1 browser refused — the page needs an update");
        return Ok(());
    }
    let peer = connection.remote_address();
    let via = Arc::new(via(relay, origin, serving));
    match session::run(connection.clone(), serving.clone(), sem, via, unadmitted).await {
        Ok(crate::native::Served::Session) => tracing::info!(%peer, "browser session complete"),
        Ok(
            crate::native::Served::ProbeClose
            | crate::native::Served::Management
            | crate::native::Served::Files
            | crate::native::Served::Access,
        ) => {}
        Err(e) => {
            // The typed close the native plane would send, and the same code and sentence on a
            // stream first: WebKit hands a page nothing about an application close, so the
            // stream is the only way a Safari user reads why.
            let refusal = e
                .downcast_ref::<crate::native::RefusedConnect>()
                .filter(|refused| !refused.told)
                .map(|refused| &refused.refusal);
            let detail = format!("{e:#}");
            // The chain stays in the log. A page words a message that comes with no English.
            let (code, said) = match refusal {
                Some(refusal) => {
                    let mut said = refusal.said();
                    said.text.clear();
                    (refusal.code(), said)
                }
                None => {
                    let failed = punktfunk_core::reject::RejectReason::SetupFailed;
                    let said = crate::native::setup_failed_sentence(&e)
                        .unwrap_or_else(|| crate::native::Said::new(&failed.message_id(), ""));
                    (failed.close_code(), said)
                }
            };
            let refused = said.refused(code);
            let reason = refused.reason.clone();
            refuse(&connection, refused).await;
            connection.close(wtransport::VarInt::from_u32(code), reason.as_bytes());
            tracing::warn!(%peer, code, error = %detail, "browser session ended with error");
        }
    }
    Ok(())
}

/// What a page that dials `punktfunk/1` is told.
const OLDER_PAGE: &str =
    "This page is older than the host. Reload it or update the app, then try again.";

/// Say why on a fresh unidirectional stream, then give the browser a moment to read it. The
/// close that follows carries no retransmit, so the wait is what makes the message arrive. The
/// stream carries the `Refused` frame alone.
pub(crate) async fn refuse(
    connection: &wtransport::Connection,
    refused: punktfunk_core::quic::Refused,
) {
    use punktfunk_core::quic::v2::msg::V2Message;
    say_then_wait(connection, &refused.encode_v2()).await;
}

/// [`refuse`] in `punktfunk/1`'s framing, the only refusal a page from before `/pf2` reads.
async fn refuse_older_page(connection: &wtransport::Connection, code: u32, reason: &str) {
    let refused = punktfunk_core::quic::Refused {
        code,
        reason: reason.to_string(),
        ..Default::default()
    };
    say_then_wait(
        connection,
        &punktfunk_core::quic::pkf1::frame(&refused.encode_pkf1()),
    )
    .await;
}

async fn say_then_wait(connection: &wtransport::Connection, bytes: &[u8]) {
    let sent = async {
        let mut uni = connection.open_uni().await?.await?;
        tokio::io::AsyncWriteExt::write_all(&mut uni, bytes).await?;
        uni.finish().await?;
        anyhow::Ok(())
    };
    if tokio::time::timeout(Duration::from_secs(1), sent)
        .await
        .is_ok()
    {
        let _ = tokio::time::timeout(Duration::from_millis(300), connection.closed()).await;
    }
}

/// Phase 1's echo, at `/echo` in a debug build: the page connects, sends datagrams and control
/// bytes, and gets them back. It is what the seam's measurements run against.
#[cfg(debug_assertions)]
async fn echo(connection: wtransport::Connection) -> Result<()> {
    loop {
        tokio::select! {
            datagram = connection.receive_datagram() => {
                let datagram = datagram.context("receive datagram")?;
                connection.send_datagram(&*datagram).context("echo datagram")?;
            }
            stream = connection.accept_bi() => {
                let (mut tx, mut rx) = stream.context("accept control stream")?;
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    while let Ok(Some(n)) = rx.read(&mut buf).await {
                        if tx.write_all(&buf[..n]).await.is_err() {
                            break;
                        }
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The box's Seat defaults decide a seat's plane over its own switch; a seat host the box
    /// wrote none for keeps its own.
    #[test]
    fn a_seat_s_plane_follows_the_box_over_its_own_switch() {
        let box_says = |browser: bool| pf_host_config::seat_defaults::SeatDefaults {
            end_on_game_exit: true,
            max_mode: None,
            takeover: true,
            library_writable: true,
            dualsense_usbip: false,
            mouse_speed: 100,
            browser,
            browser_origins: vec!["https://box:47992".into()],
            background_input: true,
            ipv6: false,
            ipv6_public: false,
            clipboard: None,
            seat_limit: 6,
        };
        let own = |on: bool| pf_host_config::HostConfig {
            webtransport: on,
            webtransport_origins: vec!["https://own".into()],
            ..Default::default()
        };
        let boxed = Some(vec!["https://box:47992".to_string()]);
        assert_eq!(wanted_origins(Some(box_says(true)), &own(false)), boxed);
        assert_eq!(wanted_origins(Some(box_says(false)), &own(true)), None);
        assert_eq!(
            wanted_origins(None, &own(true)),
            Some(vec!["https://own".into()])
        );
        assert_eq!(wanted_origins(None, &own(false)), None);
    }

    /// A throwaway identity's attesting keys, and the identity itself.
    fn attesters() -> (Attesters, crate::identity::NativeIdentity) {
        let ident = crate::identity::ephemeral().expect("mint a native identity");
        let (cert, key) = crate::identity::ephemeral_browser_key().expect("mint a browser key");
        (Attesters::new(&ident, (&cert, &key)).unwrap(), ident)
    }

    /// The two-week ceiling is a hard refusal in the browser, and a certificate that misses it
    /// fails at connect time with nothing useful to read. Check what we publish, that the hash
    /// is the 64 lowercase hex characters `serverCertificateHashes` parses, and that the key is
    /// P-384, in the certificate and in the identity that serves it.
    #[test]
    fn minted_identity_is_short_lived_and_publishes_a_usable_hash() {
        let before = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let (attesters, _) = attesters();
        let (identity, p) = mint(9778, &["localhost".to_string()], &attesters).expect("mint");
        // The certificate the endpoint serves is the one whose hash is published.
        let leaf = &identity.certificate_chain().as_slice()[0];
        assert_eq!(hex::encode(leaf.hash().as_ref()), p.cert_hash);
        let (_, x509) = x509_parser::parse_x509_certificate(leaf.der()).unwrap();
        let curve = x509.public_key().algorithm.parameters.as_ref().unwrap();
        assert_eq!(curve.as_oid().unwrap().to_id_string(), "1.3.132.0.34");
        let validity = x509.validity().not_after.timestamp() as u64;
        assert!(validity - before < 14 * 24 * 60 * 60);

        assert_eq!(p.port, 9778);
        assert_eq!(p.cert_hash.len(), 64, "SHA-256 as hex");
        assert!(
            p.cert_hash
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "lowercase hex only: {}",
            p.cert_hash
        );
        let lifetime = p.expires_at - before;
        assert!(
            lifetime < 14 * 24 * 60 * 60,
            "must stay under the spec's two weeks, got {lifetime}s"
        );
        assert!(lifetime > 12 * 24 * 60 * 60, "and not be pointlessly short");
        assert!(
            ROTATE_AFTER.as_secs() < lifetime,
            "rotation must come before expiry"
        );
    }

    /// The gate that stands in for the same-origin policy WebTransport does not get.
    #[test]
    fn origin_gate_admits_only_what_was_configured() {
        let allowed = vec!["https://host.local:47990".to_string()];
        assert!(origin_allowed(Some("https://host.local:47990"), &allowed));
        assert!(!origin_allowed(Some("https://evil.example"), &allowed));
        // No Origin is not a page: a packaged TV app dials without one, and a browser cannot.
        // The list is a rule for pages, so it does not apply.
        assert!(origin_allowed(None, &allowed));
        // Exact match only: a prefix or a suffix is a different origin.
        assert!(!origin_allowed(
            Some("https://host.local:47990.evil.example"),
            &allowed
        ));
        assert!(!origin_allowed(
            Some("https://evil.host.local:47990"),
            &allowed
        ));
        // Unconfigured means "any", which is what a host with no console setting has to mean.
        assert!(origin_allowed(Some("https://anything"), &[]));
        assert!(origin_allowed(None, &[]));
    }

    /// Eight sessions from one address wait for admission; the ninth is refused while another
    /// address still gets in, and a slot given back is free again. Sixty-four in all.
    #[test]
    fn unadmitted_sessions_are_capped_per_address_and_in_all() {
        let pool = Arc::new(Unadmitted::default());
        let one: std::net::IpAddr = "192.168.1.20".parse().unwrap();
        let other: std::net::IpAddr = "192.168.1.21".parse().unwrap();
        let mut held: Vec<_> = (0..UNADMITTED_PER_ADDR)
            .map(|_| pool.take(one).expect("under the per-address cap"))
            .collect();
        assert!(pool.take(one).is_none(), "the ninth from one address");
        let mapped: std::net::IpAddr = "::ffff:192.168.1.20".parse().unwrap();
        assert!(pool.take(mapped).is_none(), "the same address, v4-mapped");
        assert!(pool.take(other).is_some(), "another address still connects");
        held.pop();
        assert!(pool.take(one).is_some(), "a slot given back is free again");

        let pool = Arc::new(Unadmitted::default());
        let _all: Vec<_> = (0..UNADMITTED_TOTAL)
            .map(|i| pool.take(std::net::Ipv4Addr::new(10, 0, 0, i as u8).into()))
            .collect::<Option<_>>()
            .expect("under the total cap");
        assert!(pool.take(other).is_none(), "the plane is full");
    }

    /// A full plane gives a newcomer the oldest slot of the source holding the most, when that
    /// source holds at least two more. Among equals, the source whose oldest session is newest
    /// loses it. An admitted session is out of reach.
    #[test]
    fn a_full_plane_evicts_the_oldest_of_the_busiest_source() {
        use tokio::sync::oneshot::error::TryRecvError;
        let pool = Arc::new(Unadmitted::default());
        let source = |i: u8| -> std::net::IpAddr { std::net::Ipv4Addr::new(10, 0, 0, i).into() };
        // Filled in order, so the sources' oldest sessions are 0, 8, …, 56.
        let mut held: Vec<Vec<_>> = (0..8)
            .map(|i| {
                (0..UNADMITTED_PER_ADDR)
                    .map(|_| pool.take(source(i)).expect("under the caps"))
                    .collect()
            })
            .collect();
        assert_eq!(pool.held(), UNADMITTED_TOTAL);

        let _newcomer = pool.take(source(100)).expect("a newcomer evicts");
        assert_eq!(pool.held(), UNADMITTED_TOTAL);
        let (slot, mut evicted) = held[7].remove(0);
        assert_eq!(
            evicted.try_recv(),
            Ok(()),
            "source 7 filled last, so it loses the tie"
        );
        assert!(!slot.admit(), "an evicted session is not admitted");
        assert!(
            pool.take(source(7)).is_none(),
            "seven against eight evicts nobody"
        );

        let (slot, mut told) = held[6].remove(0);
        assert!(slot.admit());
        assert_eq!(told.try_recv(), Err(TryRecvError::Closed));
        let _second = pool.take(source(101)).expect("a slot given back is free");
        let _third = pool.take(source(102)).expect("a newcomer evicts");
        assert_eq!(
            held[5][0].1.try_recv(),
            Ok(()),
            "of the sources holding eight, source 5's oldest session is newest"
        );
        for (_, rx) in held[6..].iter_mut().flatten() {
            assert_eq!(rx.try_recv(), Err(TryRecvError::Empty));
        }
        assert_eq!(pool.held(), UNADMITTED_TOTAL);
    }

    /// A browser's session comes up under the plane's limits, on the minted P-384 certificate
    /// pinned by its hash, and what it writes to streams the host never reads stops at the
    /// connection window. Eight streams would hold 10 MB without it.
    #[tokio::test]
    async fn a_browser_cannot_fill_past_the_plane_s_window() {
        let window = punktfunk_core::quic::endpoint::HOST_RECEIVE_WINDOW as usize;
        let (identity, _) = mint(0, &["localhost".into()], &attesters().0).unwrap();
        let cert = identity.certificate_chain().as_slice()[0].hash();
        let loopback: SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = Endpoint::server(
            ServerConfig::builder()
                .with_bind_address(loopback)
                .with_custom_transport(identity, plane_transport())
                .build(),
        )
        .unwrap();
        let url = format!("https://127.0.0.1:{}/", server.local_addr().unwrap().port());
        tokio::spawn(async move {
            let _held = server.accept().await.await.unwrap().accept().await.unwrap();
            std::future::pending::<()>().await;
        });
        // wtransport's own hash check takes P-256 alone, where a browser also takes P-384. The
        // native clients' verifier pins the same hash.
        let pin = punktfunk_core::tls::PinVerify::new(Some(*cert.as_ref()));
        let mut tls = punktfunk_core::tls::pinned_builder(pin)
            .unwrap()
            .with_no_client_auth();
        tls.alpn_protocols = vec![b"h3".to_vec()];
        let page = Endpoint::client(
            wtransport::ClientConfig::builder()
                .with_bind_address(loopback)
                .with_custom_tls(tls)
                .build(),
        )
        .unwrap()
        .connect(url)
        .await
        .unwrap();

        let stuck = Duration::from_millis(50);
        let chunk = vec![0u8; 64 * 1024];
        let mut sent = 0;
        let mut streams = Vec::new();
        for _ in 0..8 {
            // A full window holds back the next stream's own header too.
            let open = async { page.open_bi().await.unwrap().await.unwrap() };
            let Ok((mut tx, rx)) = tokio::time::timeout(stuck, open).await else {
                break;
            };
            while let Ok(Ok(n)) = tokio::time::timeout(stuck, tx.write(&chunk)).await {
                sent += n;
            }
            streams.push((tx, rx));
        }
        assert!(sent > window / 2, "the streams took data: {sent}");
        assert!(sent <= window, "{sent} bytes unread on one connection");
    }

    /// `--open` and an empty origin list are each an operator's choice; together they are a
    /// desktop any page can drive, because nothing else stands in front of the session.
    #[test]
    fn an_open_plane_must_name_the_pages_that_may_reach_it() {
        let named = vec!["https://web.punktfunk.io".to_string()];
        assert!(is_confined(true, &[]), "pairing carries it alone");
        assert!(
            is_confined(false, &named),
            "the origin list carries it alone"
        );
        assert!(is_confined(true, &named));
        assert!(!is_confined(false, &[]), "neither: refuse to bind");
    }

    /// The whole point of the attestation: a browser holding only a host fingerprint can decide
    /// whether this plane's throwaway certificate belongs to that host. Each of the three keys
    /// attests the hash under its own certificate, the P-256 one still the identity's, and the
    /// P-256 identity names the other two in its rollover statement.
    #[test]
    fn attestation_verifies_against_the_pinned_host_certificate() {
        use base64::Engine as _;
        use punktfunk_core::tls::{
            cert_fingerprint, verify_plane_attestation, verify_plane_rollover,
        };
        let pem_der = |pem: &str| {
            let (_, pem) = x509_parser::pem::parse_x509_pem(pem.as_bytes()).unwrap();
            pem.contents
        };
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.decode(s).unwrap();
        let (attesters, ident) = attesters();
        let cert_hash = "a".repeat(64);
        let a = attesters.attest(&cert_hash).unwrap();
        let p256 = b64(&a.host_cert_der);
        assert_eq!(
            p256,
            pem_der(&ident.cert_pem),
            "the identity every pin names"
        );
        assert_eq!(b64(&a.mldsa_cert_der), pem_der(&ident.mldsa_cert_pem));

        for (sig, der) in [
            (&a.cert_hash_sig, &a.host_cert_der),
            (&a.browser_sig, &a.browser_cert_der),
            (&a.mldsa_sig, &a.mldsa_cert_der),
        ] {
            let (sig, der) = (hex::decode(sig).unwrap(), b64(der));
            // The fingerprint that comes back is the one the browser pinned.
            assert_eq!(
                verify_plane_attestation(&cert_hash, &sig, &der).expect("attestation verifies"),
                cert_fingerprint(&der),
            );
            assert!(
                verify_plane_attestation(&"b".repeat(64), &sig, &der).is_err(),
                "a different hash must not verify"
            );
            assert!(
                verify_plane_attestation(&cert_hash, &sig, &p256).is_err() || der == p256,
                "another key's certificate must not verify"
            );
        }
        let browser_fp = cert_fingerprint(&b64(&a.browser_cert_der));
        let mldsa_fp = cert_fingerprint(&b64(&a.mldsa_cert_der));
        let rollover = hex::decode(&a.rollover_sig).unwrap();
        assert_eq!(
            verify_plane_rollover(&rollover, &p256, &browser_fp, &mldsa_fp).unwrap(),
            cert_fingerprint(&p256)
        );
        assert!(verify_plane_rollover(&rollover, &p256, &mldsa_fp, &browser_fp).is_err());

        // The same key over the bare hash: the context is part of the message.
        let bare = attesters.p256.sign(cert_hash.as_bytes()).unwrap();
        let bare = hex::decode(bare).unwrap();
        assert!(verify_plane_attestation(&cert_hash, &bare, &p256).is_err());
    }
}
