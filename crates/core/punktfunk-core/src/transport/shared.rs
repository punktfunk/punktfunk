//! One UDP socket for QUIC and `punktfunk/2` media. A packet whose first byte has its two top
//! bits clear is media; anything else is QUIC (RFC 9443). Neither endpoint offers QUIC bit
//! greasing, so its peer never clears those bits on a QUIC packet toward it. An invite packet is
//! neither: a client joins before it reads here, and drops the punches still to come.
//!
//! Client: [`client_socket`] starts a native thread that owns every read. QUIC packets go to
//! quinn through the [`ClientSocket`] it returns; media from the host's address goes to the
//! session through [`ClientMedia`], a bounded queue. Video never enters an async runtime.
//! On Apple the socket connects to the host once it is known ([`ClientMedia::set_host`]), and
//! again after a silence that reads as a dead path ([`Silence`]), and [`SETTLE`] after a refused
//! send or a path change ([`ClientMedia::reconnector`]).
//!
//! Host: [`MediaSender`] sends media on a clone of the endpoint's socket, toward the
//! connection's current address and from the address the client dialed. quinn moves that
//! address on the first authenticated packet from a new one and validates it afterwards. Media
//! follows a port-only rebind at once and a new IP once validation has had time to finish.
//! Invite packets ([`pf_invite`]) arrive on the same socket and go to [`InvitePackets`], a
//! bounded queue; quinn never sees one.

use super::{BufPool, RecvBatch, Transport};
use crate::packet_log::ReadStamp;
use quinn::udp::{RecvMeta, Transmit, UdpSocketState};
use std::collections::VecDeque;
use std::io::IoSliceMut;
use std::net::{IpAddr, SocketAddr, UdpSocket};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

/// Whether a datagram on the shared socket is media rather than QUIC.
pub fn is_media(first_byte: u8) -> bool {
    first_byte & 0xC0 == 0
}

/// Media batches the client queues for the session; past this it drops the newest, as a full
/// socket buffer would.
const MEDIA_QUEUE: usize = 8192;
/// QUIC packets queued for quinn; quinn drains them on every wake.
const QUIC_QUEUE: usize = 1024;
/// Datagrams one read takes, and the buffer each needs with GRO.
const BATCH: usize = 32;
/// How long before its read's stamp a datagram can have arrived, µs: a full batch of full-size
/// datagrams at 1 Gbit/s.
pub(crate) const STAMP_ERROR_US: u32 = BATCH as u32 * 1500 * 8 / 1_000;
const READ_BUF: usize = 64 * 1024;
/// Receive buffers out at once, read and queued, in bytes: 512 with GRO, ~3600 datagrams without.
const POOL_BYTES: usize = 32 * 1024 * 1024;
/// How long the reader waits before it looks at its stop flag again.
const WAIT: Duration = Duration::from_millis(100);
/// Empty waits in a row that read as a dead path: one second. A live host sends media, audio
/// or a keep-alive well inside it.
const SILENT_WAITS: u32 = 10;
/// The same while the client asked for no video: five seconds. A keep-alive may then be all that
/// comes, one every four seconds, and QUIC gives up on a dead path only after eight.
const QUIET_WAITS: u32 = 50;
/// How long a reconnect waits after a refused send or a path change. A VPN applying its
/// settings leaves the tunnel's routes out for milliseconds, and a connect inside that gap
/// takes its source address from the default route.
const SETTLE: Duration = Duration::from_millis(100);

/// The client socket's counters, and the flag that stops its reader.
#[derive(Debug, Default)]
pub struct SharedStats {
    stop: AtomicBool,
    /// The socket refused a QUIC send as its buffer was full: the next send waits.
    full: AtomicBool,
    /// The client asked for no video ([`Self::expect_quiet`]).
    quiet: AtomicBool,
    host: Mutex<Option<SocketAddr>>,
    /// Media packets handed to the session.
    pub media: AtomicU64,
    /// Media packets dropped because the session's queue was full.
    pub media_dropped: AtomicU64,
    /// Media-shaped packets from an address that is not the host's.
    pub foreign: AtomicU64,
    /// QUIC packets handed to quinn.
    pub quic: AtomicU64,
    /// QUIC packets dropped because quinn's queue was full.
    pub quic_dropped: AtomicU64,
    // The calls the socket refused, by kind.
    send_failures: Failures,
    read_failures: Failures,
    wait_failures: Failures,
    connect_failures: Failures,
    /// When the requested reconnect falls due.
    reconnect_at: Mutex<Option<Instant>>,
    /// What the session sends after a requested reconnect, from the new source.
    nudge: Mutex<Option<Nudge>>,
}

/// The session's nudge to the host, run on the reader's thread.
struct Nudge(Box<dyn Fn() + Send + Sync>);

impl std::fmt::Debug for Nudge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Nudge")
    }
}

impl SharedStats {
    /// Reconnect once [`SETTLE`] has passed. A pending request keeps its time, so a send the
    /// socket refuses again and again still reconnects.
    fn reconnect_soon(&self) {
        self.reconnect_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_or_insert_with(|| Instant::now() + SETTLE);
    }

    /// Takes the requested reconnect if it is due.
    fn reconnect_due(&self) -> bool {
        let mut at = self.reconnect_at.lock().unwrap_or_else(|e| e.into_inner());
        let due = at.is_some_and(|t| Instant::now() >= t);
        if due {
            *at = None;
        }
        due
    }

    fn nudge(&self) {
        if let Some(Nudge(nudge)) = &*self.nudge.lock().unwrap_or_else(|e| e.into_inner()) {
            nudge();
        }
    }

    /// The client asked for no video, or for video again: how long a silence may last follows.
    pub(crate) fn expect_quiet(&self, quiet: bool) {
        self.quiet.store(quiet, Ordering::Relaxed);
    }

    /// Accept media from `host` only. Until it is set, every media packet is foreign.
    fn set_host(&self, host: SocketAddr) {
        *self.host.lock().unwrap_or_else(|e| e.into_inner()) = Some(canonical(host));
    }

    fn is_host(&self, from: SocketAddr) -> bool {
        *self.host.lock().unwrap_or_else(|e| e.into_inner()) == Some(canonical(from))
    }

    fn host_known(&self) -> bool {
        self.host
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
    }

    /// One line per silent stretch that reconnected. Failed calls beside it mean a dead socket;
    /// none means nothing reached it. `local` is the socket's source address, which a stale pick
    /// shows.
    fn log_silence(&self, silent_s: u32, local: &str) {
        tracing::warn!(
            silent_s,
            local,
            send_failures = self.send_failures.total(),
            read_failures = self.read_failures.total(),
            wait_failures = self.wait_failures.total(),
            connect_failures = self.connect_failures.total(),
            quic = self.quic.load(Ordering::Relaxed),
            media = self.media.load(Ordering::Relaxed),
            "shared socket silent"
        );
    }
}

/// One kind of call the socket refused. The first refusal logs, then at most one line a
/// second, so a socket that refuses every call cannot flood the log.
#[derive(Debug, Default)]
struct Failures {
    total: AtomicU64,
    /// When the last line went out, and the total it reported.
    logged: Mutex<Option<(Instant, u64)>>,
}

impl Failures {
    fn note(&self, call: &'static str, e: &std::io::Error) {
        let total = self.total.fetch_add(1, Ordering::Relaxed) + 1;
        let mut logged = self.logged.lock().unwrap_or_else(|e| e.into_inner());
        let now = Instant::now();
        if logged.is_some_and(|(at, _)| now.duration_since(at) < Duration::from_secs(1)) {
            return;
        }
        let since_last = total - logged.map_or(0, |(_, n)| n);
        *logged = Some((now, total));
        tracing::warn!(call, error = %e, since_last, total, "shared socket call failed");
    }

    fn total(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }
}

/// IPv4 as itself, whether the socket reported it plain or v4-mapped.
fn canonical(a: SocketAddr) -> SocketAddr {
    match a {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), v6.port()),
            None => a,
        },
        v4 => v4,
    }
}

/// `a` as a socket of the other family sends to it: IPv4 v4-mapped on an IPv6 socket.
fn mapped(a: SocketAddr, v6_socket: bool) -> SocketAddr {
    match a {
        SocketAddr::V4(v4) if v6_socket => {
            SocketAddr::new(IpAddr::V6(v4.ip().to_ipv6_mapped()), v4.port())
        }
        other => other,
    }
}

struct QuicQueue {
    packets: VecDeque<(Vec<u8>, RecvMeta)>,
    waker: Option<Waker>,
}

/// The host the socket is connected to. A connected socket refuses an addressed send.
type Peer = Arc<Mutex<Option<SocketAddr>>>;

/// The quinn side of the client's shared socket.
pub struct ClientSocket {
    socket: Arc<UdpSocket>,
    state: Arc<UdpSocketState>,
    quic: Arc<Mutex<QuicQueue>>,
    stats: Arc<SharedStats>,
    peer: Peer,
}

impl std::fmt::Debug for ClientSocket {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientSocket")
            .field("local", &self.socket.local_addr().ok())
            .finish()
    }
}

impl Drop for ClientSocket {
    fn drop(&mut self) {
        self.stats.stop.store(true, Ordering::Relaxed);
    }
}

/// The session side of the client's shared socket: media packets, in arrival order.
pub struct ClientMedia {
    /// One reader, the session's pump; the lock is never contended.
    rx: Mutex<Receiver<RecvBatch>>,
    stats: Arc<SharedStats>,
    socket: Arc<UdpSocket>,
    /// The host the socket connects to; only Apple connects it.
    #[cfg(target_vendor = "apple")]
    peer: Peer,
    /// The uplink's QoS mark, held for the host's lifetime (a dropped Windows flow unmarks).
    qos: Mutex<Option<super::QosFlow>>,
    /// The demux queue's sending end, for [`Self::waker`].
    wake: SyncSender<RecvBatch>,
    /// The thread that owns every read, for [`Self::release`].
    reader: std::thread::JoinHandle<()>,
}

/// Connect the socket to its host again on a fresh route, so XNU picks the source address for
/// the path as it is now. A connected socket otherwise keeps its source until a send fails.
/// XNU takes the source from the route the socket cached, and a disconnect keeps that route.
/// A pick made while a tunnel's routes were out would keep the default route's address for
/// good, since each send from it caches that route again; clearing the interface binding
/// drops the route. A no-op before the host is known, and off Apple, where the socket stays unconnected
/// and routes every send. A refusal is logged, and so is a moved source.
fn reconnect(socket: &UdpSocket, peer: &Peer, stats: &SharedStats) {
    let peer = peer.lock().unwrap_or_else(|e| e.into_inner());
    let (true, Some(host)) = (cfg!(target_vendor = "apple"), *peer) else {
        return;
    };
    if let Err(e) = drop_cached_route(socket) {
        stats.connect_failures.note("unbind", &e);
    }
    let before = socket.local_addr().ok();
    if let Err(e) = socket.connect(host) {
        stats.connect_failures.note("connect", &e);
        return;
    }
    let after = socket.local_addr().ok();
    if let (Some(from), Some(to)) = (before, after) {
        if from.ip() != to.ip() {
            tracing::info!(from = %from.ip(), to = %to.ip(), "shared socket source moved");
        }
    }
}

/// Clears the socket's interface binding (`IP_BOUND_IF`), which drops the route it cached.
#[cfg(target_vendor = "apple")]
fn drop_cached_route(socket: &UdpSocket) -> std::io::Result<()> {
    let sock = socket2::SockRef::from(socket);
    match socket.local_addr()? {
        SocketAddr::V4(_) => sock.bind_device_by_index_v4(None),
        SocketAddr::V6(_) => sock.bind_device_by_index_v6(None),
    }
}

#[cfg(not(target_vendor = "apple"))]
fn drop_cached_route(_: &UdpSocket) -> std::io::Result<()> {
    Ok(())
}

impl ClientMedia {
    pub fn stats(&self) -> &Arc<SharedStats> {
        &self.stats
    }

    /// Ends a [`Transport::wait_owned`] in progress, or the next one, without a datagram: it
    /// queues an empty batch, which the session reads past.
    pub fn waker(&self) -> impl Fn() + Send + Sync + 'static {
        let wake = self.wake.clone();
        move || {
            let _ = wake.try_send(RecvBatch::single(Vec::new()));
        }
    }

    /// Accept media from `host` only, and mark what goes up to it (input, acks, the mic) as
    /// audio-class QoS, the same rule as the host's own marks: private peers, unless forced.
    /// On Apple the socket also connects to it: an unconnected one measured a ceiling near
    /// 150k datagrams a second (1.7 Gbit/s of video), with no drop counted.
    pub fn set_host(&self, host: SocketAddr) {
        let host = canonical(host);
        self.stats.set_host(host);
        *self.qos.lock().unwrap_or_else(|e| e.into_inner()) =
            super::set_media_qos_to(&self.socket, host, super::MediaClass::Audio);
        #[cfg(target_vendor = "apple")]
        {
            let mut peer = self.peer.lock().unwrap_or_else(|e| e.into_inner());
            match self.socket.connect(host) {
                Ok(()) => *peer = Some(host),
                Err(e) => tracing::warn!(error = %e, "shared socket stays unconnected"),
            }
        }
    }

    /// Re-picks the socket's source address [`SETTLE`] after each call, for a caller that
    /// learns the path changed. `nudge` runs after every such reconnect, on the reader's
    /// thread, so the host hears from the new source.
    pub fn reconnector(
        &self,
        nudge: impl Fn() + Send + Sync + 'static,
    ) -> impl Fn() + Send + Sync + 'static {
        *self.stats.nudge.lock().unwrap_or_else(|e| e.into_inner()) = Some(Nudge(Box::new(nudge)));
        let stats = self.stats.clone();
        move || stats.reconnect_soon()
    }

    /// Frees the socket for another endpoint toward another host, on a clone the caller holds.
    /// The reader has ended when this returns, after [`WAIT`] at most: quinn may still hold its
    /// side to drain a connection, and reads nothing more. On Apple this undoes the connect of
    /// [`Self::set_host`], which every clone shares.
    pub(crate) fn release(self) {
        self.stats.stop.store(true, Ordering::Relaxed);
        let _ = self.reader.join();
        #[cfg(target_vendor = "apple")]
        {
            let mut peer = self.peer.lock().unwrap_or_else(|e| e.into_inner());
            *peer = None;
            // A datagram socket disconnects on a null address, and the call returns an error
            // all the same (connect(2)).
            let _ = self.socket.connect((std::net::Ipv4Addr::UNSPECIFIED, 0));
            if self.socket.peer_addr().is_ok() {
                tracing::warn!("shared socket stays connected");
            }
        }
    }

    /// The shared socket, for its buffer and drop figures. Never read from it: the demux
    /// thread owns its receive side.
    pub fn try_clone_socket(&self) -> std::io::Result<UdpSocket> {
        self.socket.try_clone()
    }
}

/// Bind the client's shared socket and start its reader. Hand the [`ClientSocket`] to
/// `quinn::Endpoint::new_with_abstract_socket`; the [`ClientMedia`] becomes the session's
/// transport once the host speaks `punktfunk/2`.
pub fn client_socket(bind: SocketAddr) -> std::io::Result<(Arc<ClientSocket>, ClientMedia)> {
    client_socket_on(UdpSocket::bind(bind)?)
}

/// [`client_socket`] on a socket the caller bound, unconnected.
pub(crate) fn client_socket_on(
    socket: UdpSocket,
) -> std::io::Result<(Arc<ClientSocket>, ClientMedia)> {
    let socket = Arc::new(socket);
    let state = Arc::new(UdpSocketState::new((&*socket).into())?);
    super::grow_socket_buffers(&socket);
    let quic = Arc::new(Mutex::new(QuicQueue {
        packets: VecDeque::new(),
        waker: None,
    }));
    let stats = Arc::new(SharedStats::default());
    let (tx, rx) = sync_channel(MEDIA_QUEUE);
    // Without GRO a read is one datagram, so the buffer is one datagram's worth. quinn-udp
    // reports 64 segments on Windows whether or not URO is on, and nothing turns URO on.
    let coalesced = !cfg!(windows) && state.gro_segments() > 1;
    let size = if coalesced {
        READ_BUF
    } else {
        crate::packet::MAX_DATAGRAM_BYTES + 1
    };
    let pool = BufPool::new(size, (POOL_BYTES / size).max(2 * BATCH));
    let peer = Peer::default();
    let reader = Reader {
        socket: socket.clone(),
        state: state.clone(),
        quic: quic.clone(),
        media: tx.clone(),
        pool,
        stats: stats.clone(),
        peer: peer.clone(),
    };
    // As urgent as the pump it feeds: a descheduled reader is socket drops the link never had.
    let reader = std::thread::Builder::new()
        .name("punktfunk-demux".into())
        .spawn(move || {
            crate::client::pin_thread_user_interactive();
            reader.run()
        })?;
    Ok((
        Arc::new(ClientSocket {
            socket: socket.clone(),
            state,
            quic,
            stats: stats.clone(),
            peer: peer.clone(),
        }),
        ClientMedia {
            rx: Mutex::new(rx),
            stats,
            socket,
            #[cfg(target_vendor = "apple")]
            peer,
            qos: Mutex::new(None),
            wake: tx,
            reader,
        },
    ))
}

/// The empty waits in a row, and whether video was due in them.
#[derive(Default)]
struct Silence {
    waits: u32,
    quiet: bool,
}

impl Silence {
    /// One more empty wait. Its seconds once the silence reads as a dead path, and the count
    /// starts over. The silence of a pause is not held against the video that follows it.
    fn waited(&mut self, quiet: bool) -> Option<u32> {
        if std::mem::replace(&mut self.quiet, quiet) != quiet {
            self.waits = 0;
        }
        self.waits += 1;
        let limit = if quiet { QUIET_WAITS } else { SILENT_WAITS };
        let dead = self.waits == limit;
        if dead {
            self.waits = 0;
        }
        dead.then_some(limit / SILENT_WAITS)
    }
}

struct Reader {
    socket: Arc<UdpSocket>,
    state: Arc<UdpSocketState>,
    quic: Arc<Mutex<QuicQueue>>,
    media: SyncSender<RecvBatch>,
    pool: Arc<BufPool>,
    stats: Arc<SharedStats>,
    peer: Peer,
}

impl Reader {
    /// Reads until stopped. A silence from a known host that reads as a dead path ([`Silence`])
    /// reconnects the socket, since on Apple an interface that stays up but carries nothing never
    /// fails a send. A requested reconnect runs once due, then the session's nudge. Each such
    /// silence and each refused call is logged.
    fn run(self) {
        let mut bufs: Vec<Vec<u8>> = (0..BATCH)
            .map(|_| {
                self.pool
                    .take()
                    .expect("the pool holds at least two batches")
            })
            .collect();
        let mut meta = [RecvMeta::default(); BATCH];
        let mut silent = Silence::default();
        let mut silent_s = 0u32;
        let mut read = ReadStamp::default();
        while !self.stats.stop.load(Ordering::Relaxed) {
            if self.stats.reconnect_due() {
                reconnect(&self.socket, &self.peer, &self.stats);
                self.stats.nudge();
            }
            match super::udp::wait_readable(&self.socket, WAIT) {
                Ok(true) => {
                    if silent_s > 0 {
                        tracing::info!(silent_s, "shared socket readable again");
                    }
                    silent.waits = 0;
                    silent_s = 0;
                }
                Ok(false) => {
                    let quiet = self.stats.quiet.load(Ordering::Relaxed);
                    if let Some(seconds) = silent.waited(quiet) {
                        reconnect(&self.socket, &self.peer, &self.stats);
                        if self.stats.host_known() {
                            silent_s += seconds;
                            let local = self.socket.local_addr();
                            let local = local.map_or_else(|_| "-".into(), |a| a.to_string());
                            self.stats.log_silence(silent_s, &local);
                        }
                    }
                    continue;
                }
                Err(e) => {
                    self.stats.wait_failures.note("wait", &e);
                    std::thread::sleep(WAIT);
                    continue;
                }
            }
            loop {
                let n = {
                    let mut next = bufs.iter_mut();
                    let mut slices: [IoSliceMut<'_>; BATCH] = std::array::from_fn(|_| {
                        IoSliceMut::new(next.next().expect("BATCH buffers"))
                    });
                    match self
                        .state
                        .recv((&*self.socket).into(), &mut slices, &mut meta)
                    {
                        Ok(n) => n,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(e) => {
                            self.stats.read_failures.note("read", &e);
                            break;
                        }
                    }
                };
                read = read.next();
                self.route(&mut bufs[..n], &meta[..n], read);
                // A short batch emptied the socket: the wait above returns at once if more
                // arrived meanwhile, so the read that would only say `WouldBlock` is skipped.
                if n < quinn::udp::BATCH_SIZE.min(BATCH) {
                    break;
                }
            }
        }
    }

    /// Each datagram (each GRO segment) by its first byte. A buffer holding only the host's
    /// media goes to the session whole, as read; QUIC and a mixed buffer's media are copied. An
    /// invite packet is dropped uncounted, whoever sent it: the host punches on for a moment
    /// after the join. `read` is the socket read the buffers came from.
    fn route(&self, bufs: &mut [Vec<u8>], meta: &[RecvMeta], read: ReadStamp) {
        let to_session = |s: &&[u8]| is_media(s[0]) && !pf_invite::is_invite(s);
        let mut to_quinn = Vec::new();
        for (buf, m) in bufs.iter_mut().zip(meta) {
            let stride = m.stride.max(1);
            let segs = &buf[..m.len];
            let total = segs.chunks(stride).count();
            let media = segs.chunks(stride).filter(to_session).count();
            for seg in segs.chunks(stride).filter(|s| !is_media(s[0])) {
                to_quinn.push((
                    seg.to_vec(),
                    RecvMeta {
                        len: seg.len(),
                        stride: seg.len(),
                        ..*m
                    },
                ));
            }
            if media == 0 {
                continue;
            }
            if !self.stats.is_host(m.addr) {
                self.stats
                    .foreign
                    .fetch_add(media as u64, Ordering::Relaxed);
                continue;
            }
            if media < total {
                for seg in segs.chunks(stride).filter(to_session) {
                    self.hand_over(RecvBatch::single(seg.to_vec()), read, 1);
                }
                continue;
            }
            match self.pool.take() {
                Some(fresh) => {
                    let full = std::mem::replace(buf, fresh);
                    self.hand_over(self.pool.lend(full, m.len, stride), read, media);
                }
                // Every buffer is read or queued: the session is behind, as with a full queue.
                None => {
                    self.stats
                        .media_dropped
                        .fetch_add(media as u64, Ordering::Relaxed);
                }
            }
        }
        if to_quinn.is_empty() {
            return;
        }
        let mut q = self.quic.lock().unwrap_or_else(|e| e.into_inner());
        for p in to_quinn {
            if q.packets.len() == QUIC_QUEUE {
                self.stats.quic_dropped.fetch_add(1, Ordering::Relaxed);
                continue;
            }
            q.packets.push_back(p);
            self.stats.quic.fetch_add(1, Ordering::Relaxed);
        }
        if let Some(w) = q.waker.take() {
            w.wake();
        }
    }

    /// Queue `batch` (`datagrams` of media, from `read`) for the session, or count them dropped.
    fn hand_over(&self, mut batch: RecvBatch, read: ReadStamp, datagrams: usize) {
        batch.read = read;
        let counter = match self.media.try_send(batch) {
            Ok(()) => &self.stats.media,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                &self.stats.media_dropped
            }
        };
        counter.fetch_add(datagrams as u64, Ordering::Relaxed);
    }
}

/// Says when quinn may send. That is at once, except after a send the socket refused as its
/// buffer was full: then a millisecond later. quinn asks before every packet, so a wait
/// here is a wait for every key press.
#[derive(Debug)]
struct RetrySoon {
    stats: Arc<SharedStats>,
    wait: Option<Pin<Box<tokio::time::Sleep>>>,
}

impl quinn::UdpPoller for RetrySoon {
    fn poll_writable(mut self: Pin<&mut Self>, cx: &mut Context) -> Poll<std::io::Result<()>> {
        let me = &mut *self;
        if me.wait.is_none() && !me.stats.full.swap(false, Ordering::Relaxed) {
            return Poll::Ready(Ok(()));
        }
        let wait = me
            .wait
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(Duration::from_millis(1))));
        std::task::ready!(wait.as_mut().poll(cx));
        me.wait = None;
        Poll::Ready(Ok(()))
    }
}

use std::future::Future;

/// `transmit` on the connected socket: unaddressed, one datagram per segment, no ECN mark
/// (quinn's validation then stops asking for one). Any error but `WouldBlock` is a lost
/// packet, logged, and asks for a reconnect [`SETTLE`] later. A refusal can mean the device
/// roamed, or a VPN is applying its settings; a connect right now would land in that gap.
fn send_connected(socket: &UdpSocket, t: &Transmit, stats: &SharedStats) -> std::io::Result<()> {
    let segment = t.segment_size.unwrap_or(t.contents.len()).max(1);
    for datagram in t.contents.chunks(segment) {
        match socket.send(datagram) {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Err(e),
            Err(e) => {
                stats.send_failures.note("send", &e);
                stats.reconnect_soon();
                return Ok(());
            }
        }
    }
    Ok(())
}

/// Sends `t` with `class`'s DSCP in its own TOS byte toward a peer the mark applies to
/// ([`super::set_media_qos_to`]). quinn-udp gives every packet a TOS of its ECN bits, which
/// Linux reads over the socket's mark. Unmarked or refused, `t` goes through `quinn_send`,
/// which owns `WouldBlock`, GSO and error handling.
fn send_marked(
    socket: &UdpSocket,
    t: &Transmit,
    class: super::MediaClass,
    quinn_send: impl FnOnce() -> std::io::Result<()>,
) -> std::io::Result<()> {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    if super::qos::dscp_enabled_for(Some(t.destination)) {
        let tos = (class.dscp() << 2) as u8 | t.ecn.map_or(0, |e| e as u8);
        if super::udp::send_with_tos(socket, t, tos).is_ok() {
            return Ok(());
        }
    }
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    let _ = (socket, t, class);
    quinn_send()
}

/// Sends `t` through quinn-udp, and a segmented `t` the interface refuses once more, one datagram
/// per segment. A VPN interface can refuse segmentation offload (`EIO`). quinn-udp turns the
/// offload off for the next send and drops this one. At a connect that is the first flight, which
/// QUIC repeats only after a second.
fn send_split_if_refused(
    socket: &UdpSocket,
    state: &UdpSocketState,
    t: &Transmit,
) -> std::io::Result<()> {
    let Some(segment) = t.segment_size.filter(|s| (1..t.contents.len()).contains(s)) else {
        return state.send(socket.into(), t);
    };
    match state.try_send(socket.into(), t) {
        Err(e) if e.kind() != std::io::ErrorKind::WouldBlock => {
            t.contents.chunks(segment).try_for_each(|datagram| {
                let one = Transmit {
                    destination: t.destination,
                    ecn: t.ecn,
                    contents: datagram,
                    segment_size: None,
                    src_ip: t.src_ip,
                };
                state.send(socket.into(), &one)
            })
        }
        sent => sent,
    }
}

/// Invite packets a host endpoint queues for their reader; past this it drops the newest.
const INVITE_QUEUE: usize = 64;

/// The invite packets that arrive on a host endpoint's socket. Once this is dropped, the
/// endpoint drops the packets.
pub struct InvitePackets {
    queue: mpsc::Receiver<(SocketAddr, Vec<u8>)>,
    dropped: Arc<AtomicU64>,
}

impl InvitePackets {
    /// The next packet and its sender's address, or `None` once the endpoint is gone.
    pub async fn recv(&mut self) -> Option<(SocketAddr, Vec<u8>)> {
        self.queue.recv().await
    }

    /// Packets dropped because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// The host endpoint's socket: quinn's own, its packets marked as video ([`send_marked`]) and
/// invite packets taken out of its reads ([`take_invites`]).
#[derive(Debug)]
struct HostSocket {
    inner: Arc<dyn quinn::AsyncUdpSocket>,
    /// The same socket, for the marked send.
    socket: UdpSocket,
    invites: mpsc::Sender<(SocketAddr, Vec<u8>)>,
    invites_dropped: Arc<AtomicU64>,
}

/// quinn's socket for the host endpoint, wrapped by `runtime`, with marked sends, and the
/// invite packets it receives.
pub(crate) fn host_socket(
    socket: UdpSocket,
    runtime: &dyn quinn::Runtime,
) -> std::io::Result<(Arc<dyn quinn::AsyncUdpSocket>, InvitePackets)> {
    let marked = socket.try_clone()?;
    let (invites, queue) = mpsc::channel(INVITE_QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let socket = HostSocket {
        inner: runtime.wrap_udp_socket(socket)?,
        socket: marked,
        invites,
        invites_dropped: dropped.clone(),
    };
    Ok((Arc::new(socket), InvitePackets { queue, dropped }))
}

/// Hands every invite packet among the first `len` bytes of `buf` to `take` and closes the gaps
/// they leave. Returns the length of what remains. `buf` holds datagrams of `stride` bytes; the
/// last may be shorter.
fn take_invites(buf: &mut [u8], stride: usize, len: usize, mut take: impl FnMut(&[u8])) -> usize {
    let (mut at, mut kept) = (0, 0);
    while at < len {
        let end = len.min(at + stride.max(1));
        if pf_invite::is_invite(&buf[at..end]) {
            take(&buf[at..end]);
        } else {
            if kept != at {
                buf.copy_within(at..end, kept);
            }
            kept += end - at;
        }
        at = end;
    }
    kept
}

impl quinn::AsyncUdpSocket for HostSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        self.inner.clone().create_io_poller()
    }

    /// A refused marked send goes through quinn's own, which clears the readiness a
    /// `WouldBlock` leaves set.
    fn try_send(&self, transmit: &Transmit) -> std::io::Result<()> {
        send_marked(&self.socket, transmit, super::MediaClass::Video, || {
            self.inner.try_send(transmit)
        })
    }

    /// Leaves a buffer of invite packets alone at length 0, which quinn skips.
    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<std::io::Result<usize>> {
        let n = std::task::ready!(self.inner.poll_recv(cx, bufs, meta))?;
        for (buf, m) in bufs.iter_mut().zip(meta.iter_mut()).take(n) {
            m.len = take_invites(buf, m.stride, m.len, |packet| {
                // Room first: a flood past the queue costs no copy.
                match self.invites.try_reserve() {
                    Ok(slot) => slot.send((m.addr, packet.to_vec())),
                    Err(_) => {
                        self.invites_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                }
            });
        }
        Poll::Ready(Ok(n))
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.inner.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.inner.max_transmit_segments()
    }

    fn max_receive_segments(&self) -> usize {
        self.inner.max_receive_segments()
    }

    fn may_fragment(&self) -> bool {
        self.inner.may_fragment()
    }
}

impl quinn::AsyncUdpSocket for ClientSocket {
    fn create_io_poller(self: Arc<Self>) -> Pin<Box<dyn quinn::UdpPoller>> {
        Box::pin(RetrySoon {
            stats: self.stats.clone(),
            wait: None,
        })
    }

    /// Held across the send: [`ClientMedia::set_host`] connects under the same lock. An
    /// unconnected send carries the audio mark (`send_marked`).
    fn try_send(&self, transmit: &Transmit) -> std::io::Result<()> {
        let peer = self.peer.lock().unwrap_or_else(|e| e.into_inner());
        let sent = match *peer {
            Some(p) if canonical(transmit.destination) == p => {
                send_connected(&self.socket, transmit, &self.stats)
            }
            _ => send_marked(&self.socket, transmit, super::MediaClass::Audio, || {
                send_split_if_refused(&self.socket, &self.state, transmit)
            }),
        };
        if matches!(&sent, Err(e) if e.kind() == std::io::ErrorKind::WouldBlock) {
            self.stats.full.store(true, Ordering::Relaxed);
        }
        sent
    }

    fn poll_recv(
        &self,
        cx: &mut Context,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<std::io::Result<usize>> {
        let mut q = self.quic.lock().unwrap_or_else(|e| e.into_inner());
        let mut n = 0;
        while n < bufs.len().min(meta.len()) {
            let Some((pkt, m)) = q.packets.pop_front() else {
                break;
            };
            let len = pkt.len().min(bufs[n].len());
            bufs[n][..len].copy_from_slice(&pkt[..len]);
            meta[n] = RecvMeta {
                len,
                stride: len,
                ..m
            };
            n += 1;
        }
        if n == 0 {
            q.waker = Some(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(Ok(n))
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    fn max_transmit_segments(&self) -> usize {
        self.state.max_gso_segments()
    }

    fn may_fragment(&self) -> bool {
        self.state.may_fragment()
    }
}

impl Transport for ClientMedia {
    fn send(&self, _packet: &[u8]) -> std::io::Result<bool> {
        Err(std::io::Error::other("punktfunk/2 clients send no media"))
    }

    fn recv(&self) -> std::io::Result<Option<Vec<u8>>> {
        Err(std::io::Error::other(
            "punktfunk/2 media is read in batches (recv_owned)",
        ))
    }

    fn recv_owned(&self) -> std::io::Result<Option<RecvBatch>> {
        Ok(self
            .rx
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .try_recv()
            .ok())
    }

    fn wait_owned(&self, timeout: std::time::Duration) -> std::io::Result<Option<RecvBatch>> {
        use std::sync::mpsc::RecvTimeoutError as E;
        let rx = self.rx.lock().unwrap_or_else(|e| e.into_inner());
        match rx.recv_timeout(timeout) {
            Ok(batch) => Ok(Some(batch)),
            Err(E::Timeout) => Ok(None),
            // The demux is gone: a bare return here would spin the pump until it notices.
            Err(E::Disconnected) => {
                std::thread::sleep(timeout);
                Ok(None)
            }
        }
    }
}

/// `PUNKTFUNK_GSO` set to anything but `0`: the offload is pinned on for an A/B, and a loss
/// guard must stand down or it downshifts the run it is measuring.
pub fn offload_pinned() -> bool {
    std::env::var_os("PUNKTFUNK_GSO").is_some_and(|v| v != "0")
}

/// Windows refuses a send its queue has no room for with `WSAENOBUFS`, which has no
/// `ErrorKind`. The packets of that one send are lost; the next send may be taken.
fn queue_full(e: &std::io::Error) -> bool {
    cfg!(windows) && e.raw_os_error() == Some(10055)
}

/// `PUNKTFUNK_GSO=0`: the operator's off switch; GSO is on wherever the path has it.
fn gso_allowed() -> bool {
    static ALLOWED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ALLOWED.get_or_init(|| {
        let off = crate::env_on("PUNKTFUNK_GSO") == Some(false);
        if off {
            tracing::info!("PUNKTFUNK_GSO=0: media leaves one packet per send");
        }
        !off
    })
}

/// The host's media sender on a connection's shared socket.
pub struct MediaSender {
    /// Before `socket`: a Windows flow leaves before it closes.
    route: Mutex<Route>,
    socket: UdpSocket,
    state: UdpSocketState,
    conn: quinn::Connection,
    v6_socket: bool,
    staging: Mutex<Vec<u8>>,
    /// Send offload for this session; the host's loss guard clears it for good
    /// ([`Self::set_offload_switch`]).
    offload: Arc<AtomicBool>,
    /// Sends the OS refused for a reason other than a full buffer or queue.
    failures: Failures,
}

/// Where media goes, and the move it is waiting out.
struct Route {
    to: SocketAddr,
    /// The address quinn moved to, when media first saw it, and how long media waits there.
    /// The wait is fixed at that first sight: `conn.rtt()` moves with the new path's samples.
    moving: Option<(SocketAddr, std::time::Instant, Duration)>,
    /// `conn.rtt()` of the path to `to`, which quinn leaves on a move. Read every
    /// [`RTT_EVERY`]th send: the read takes the connection's lock.
    rtt: Duration,
    sends: u8,
    /// The video mark toward `to`. A Windows flow is bound to one destination.
    qos: Option<super::QosFlow>,
}

/// Whether media to a client that moved `from` → `to`, `waited` ago, is still inside `hold`.
/// Only a new IP waits: a port-only NAT rebind has no third party to hit.
fn still_validating(from: SocketAddr, to: SocketAddr, waited: Duration, hold: Duration) -> bool {
    from.ip() != to.ip() && waited < hold
}

/// The RTT the host's quinn gives a path it has no sample for, set on its server config. It
/// sizes [`validation_hold`]: 100 ms holds media about a second after a real IP change, and
/// costs one early handshake retransmit on a link slower than 300 ms.
pub(crate) const HOST_INITIAL_RTT: Duration = Duration::from_millis(100);

/// Sends between two reads of the stable path's RTT. A smoothed RTT moves an eighth per sample.
const RTT_EVERY: u8 = 16;

/// The `max_ack_delay` every quinn endpoint advertises. A modified client may advertise up to
/// 16 s, which stretches quinn's timer past the hold; quinn does not expose the peer's value.
const PEER_MAX_ACK_DELAY: Duration = Duration::from_millis(25);

/// An upper bound of quinn's path validation timer for a move to a new IP. quinn arms
/// `3 × max(PTO of the new path, PTO of the old one)`, `PTO = rtt + max(4 × rttvar, 1 ms) +
/// max_ack_delay`. The new path starts at [`HOST_INITIAL_RTT`] with `rttvar` half of it. quinn's
/// `rttvar` is not exposed, but it stays within `2 × rtt` (each sample moves both toward it),
/// so `old_rtt`, the old path's RTT, bounds the old PTO at `9 × rtt + max_ack_delay`. The
/// margin covers timer granularity. Counted from the first sight of the move, which is no
/// earlier than quinn's own start, the hold outlasts the timer for the RTT media last read. A
/// client that inflates its RTT between two reads stretches quinn's timer past it.
fn validation_hold(old_rtt: Duration) -> Duration {
    let pto = |rtt: Duration, var: Duration| {
        rtt + (4 * var).max(Duration::from_millis(1)) + PEER_MAX_ACK_DELAY
    };
    let new_path = pto(HOST_INITIAL_RTT, HOST_INITIAL_RTT / 2);
    let old_path = pto(old_rtt, 2 * old_rtt);
    3 * new_path.max(old_path) + Duration::from_millis(100)
}

impl MediaSender {
    /// `socket` is the endpoint's own (a clone of what quinn reads); `conn` names the peer,
    /// which picks the video mark ([`super::set_media_qos_to`]).
    pub fn new(socket: &UdpSocket, conn: quinn::Connection) -> std::io::Result<MediaSender> {
        let socket = socket.try_clone()?;
        let state = UdpSocketState::new((&socket).into())?;
        let v6_socket = socket.local_addr()?.is_ipv6();
        let to = mapped(canonical(conn.remote_address()), v6_socket);
        let qos = super::set_media_qos_to(&socket, to, super::MediaClass::Video);
        Ok(MediaSender {
            route: Mutex::new(Route {
                to,
                moving: None,
                rtt: conn.rtt(),
                sends: 0,
                qos,
            }),
            socket,
            state,
            conn,
            v6_socket,
            staging: Mutex::new(Vec::new()),
            offload: Arc::new(AtomicBool::new(true)),
            failures: Failures::default(),
        })
    }

    /// Share the offload switch: `false` sends every packet on its own, as `PUNKTFUNK_GSO=0`
    /// does, for the rest of the session.
    pub fn set_offload_switch(&mut self, switch: Arc<AtomicBool>) {
        self.offload = switch;
    }

    /// Where the next packet goes and from which local address, or `None` while it is held.
    /// quinn moves `remote_address()` on the first authenticated packet from a new address and
    /// validates it afterwards; its own sends are capped against amplification and media is
    /// not. Media follows a new IP once [`validation_hold`] has passed since it was first seen,
    /// by when quinn has validated it or moved back. The mark moves with the route.
    fn path(&self) -> Option<(SocketAddr, Option<IpAddr>)> {
        let seen = mapped(canonical(self.conn.remote_address()), self.v6_socket);
        let mut r = self.route.lock().unwrap_or_else(|e| e.into_inner());
        if seen == r.to {
            r.moving = None;
            r.sends = r.sends.wrapping_add(1);
            if r.sends % RTT_EVERY == 0 {
                r.rtt = self.conn.rtt();
            }
        } else {
            let now = std::time::Instant::now();
            let (since, hold) = match r.moving {
                Some((addr, since, hold)) if addr == seen => (since, hold),
                _ => {
                    let hold = validation_hold(r.rtt);
                    r.moving = Some((seen, now, hold));
                    (now, hold)
                }
            };
            if still_validating(r.to, seen, now.duration_since(since), hold) {
                return None;
            }
            r.moving = None;
            r.qos = None;
            r.qos = super::set_media_qos_to(&self.socket, seen, super::MediaClass::Video);
            r.to = seen;
        }
        Some((r.to, self.conn.local_ip()))
    }

    /// One send of the packets in `run`, cut at `segment`, marked as video as [`send_marked`]
    /// marks. On Linux the kernel gathers a marked packet or an unmarked run from the packets
    /// themselves; an unmarked one carries TOS 0, as quinn-udp's send does. quinn-udp's send
    /// takes one buffer, so elsewhere, or after a gathered send refused for any reason but a
    /// full buffer, a run of more than one is copied into `staging`. `Err` is `WouldBlock` or a
    /// full queue ([`queue_full`]); any other refusal is logged and the run counts as sent, lost
    /// on the way.
    fn transmit(
        &self,
        to: SocketAddr,
        from: Option<IpAddr>,
        run: &[&[u8]],
        segment: Option<usize>,
    ) -> std::io::Result<()> {
        // The gathered send's result, where one was tried. Unmarked, its TOS is 0, as quinn-udp
        // writes: the socket's own TOS is the newest session's mark, maybe another peer's.
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let gathered = {
            let marked = super::qos::dscp_enabled_for(Some(to));
            let tos = if marked {
                (super::MediaClass::Video.dscp() << 2) as u8
            } else {
                0
            };
            (run.len() <= GATHER_MAX && (marked || run.len() > 1)).then(|| {
                let mut iov = [std::io::IoSlice::new(&[]); GATHER_MAX];
                for (slot, p) in iov.iter_mut().zip(run) {
                    *slot = std::io::IoSlice::new(p);
                }
                let iov = &iov[..run.len()];
                super::udp::send_gathered_with_tos(&self.socket, to, from, iov, segment, tos)
            })
        };
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let gathered: Option<std::io::Result<()>> = None;
        match &gathered {
            Some(Ok(())) => return Ok(()),
            // quinn-udp's send would find the same full buffer: no copy, no second call.
            Some(Err(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                return Err(std::io::ErrorKind::WouldBlock.into());
            }
            _ => {}
        }
        let mut staging = None;
        let contents = match run {
            [p] => *p,
            _ => {
                let s = staging.insert(self.staging.lock().unwrap_or_else(|e| e.into_inner()));
                s.clear();
                for p in run {
                    s.extend_from_slice(p);
                }
                &s[..]
            }
        };
        let t = Transmit {
            destination: to,
            ecn: None,
            contents,
            segment_size: segment,
            src_ip: from,
        };
        // quinn-udp's own `send` reports every refusal but `WouldBlock` as sent, so a full
        // queue would never be counted.
        let quinn = || match self.state.try_send((&self.socket).into(), &t) {
            Err(e) if e.kind() != std::io::ErrorKind::WouldBlock && !queue_full(&e) => {
                self.failures.note("send", &e);
                Ok(())
            }
            r => r,
        };
        match gathered {
            // Refused gathered, the run leaves through quinn-udp as `send_marked` falls back.
            Some(_) => quinn(),
            None => send_marked(&self.socket, &t, super::MediaClass::Video, quinn),
        }
    }
}

/// Packets one gathered send takes at most: quinn-udp's GSO segment limit, far under the
/// kernel's 1024 buffers a call (`UIO_MAXIOV`).
#[cfg(any(target_os = "linux", target_os = "android"))]
const GATHER_MAX: usize = 64;

/// A held packet counts as sent: it is lost on the way, as on a link that dropped it.
impl Transport for MediaSender {
    fn send(&self, packet: &[u8]) -> std::io::Result<bool> {
        let Some((to, from)) = self.path() else {
            return Ok(true);
        };
        match self.transmit(to, from, &[packet], None) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || queue_full(&e) => Ok(false),
            Err(e) => Err(e),
        }
    }

    /// An invite punch: every client's reader drops it uncounted. It is marked as the video is,
    /// so the access point keeps it behind the frame's last packets. Refused, those wait as
    /// without it.
    fn follow_frame(&self) {
        let Some((to, from)) = self.path() else {
            return;
        };
        let (tag, answers) = ([0; 8], false);
        let punch = pf_invite::Message::Punch { tag, answers }.encode();
        let _ = self.transmit(to, from, &[punch.as_slice()], None);
    }

    /// A full buffer stops the batch; a full queue costs the one packet it refused.
    fn send_batch(&self, packets: &[&[u8]]) -> std::io::Result<usize> {
        let Some((to, from)) = self.path() else {
            return Ok(packets.len());
        };
        let mut refused = 0;
        for (i, p) in packets.iter().enumerate() {
            match self.transmit(to, from, std::slice::from_ref(p), None) {
                Ok(()) => {}
                Err(e) if queue_full(&e) => refused += 1,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(i - refused),
                Err(e) => return Err(e),
            }
        }
        Ok(packets.len() - refused)
    }

    /// Runs of equal-size packets leave as one offloaded send ([`Self::transmit`]), each run
    /// within the platform's segment limit and under the UDP payload bound of either IP family;
    /// the last packet of a run may be shorter. An oversize run is `EMSGSIZE`: logged, and it
    /// counts as sent. A full queue costs the run it refused, a full buffer the rest. With
    /// `PUNKTFUNK_GSO=0`, or once the session's loss guard cleared the switch, packets leave
    /// one by one.
    fn send_gso(&self, packets: &[&[u8]]) -> std::io::Result<usize> {
        const GSO_MAX_PAYLOAD: usize = 65535 - 40 - 8;
        let max = self.state.max_gso_segments();
        if !gso_allowed() || !self.offload.load(Ordering::Relaxed) || max <= 1 {
            return self.send_batch(packets);
        }
        let Some((to, from)) = self.path() else {
            return Ok(packets.len());
        };
        let (mut sent, mut refused) = (0, 0);
        while sent < packets.len() {
            let size = packets[sent].len();
            let cap = (GSO_MAX_PAYLOAD / size.max(1)).clamp(1, max);
            let mut end = sent + 1;
            while end < packets.len()
                && end - sent < cap
                && packets[end].len() <= size
                && packets[end - 1].len() == size
            {
                end += 1;
            }
            let segment = (end - sent > 1).then_some(size);
            match self.transmit(to, from, &packets[sent..end], segment) {
                Ok(()) => {}
                Err(e) if queue_full(&e) => refused += end - sent,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => return Err(e),
            }
            sent = end;
        }
        Ok(sent - refused)
    }

    fn recv(&self) -> std::io::Result<Option<Vec<u8>>> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU8;

    /// The kernel takes at most 128 segments in one send, so it refuses these 130. All of them fit
    /// the receiver's default buffer.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_refused_segmented_send_goes_out_datagram_by_datagram() {
        let host = UdpSocket::bind("127.0.0.1:0").unwrap();
        host.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").unwrap();
        let state = UdpSocketState::new((&client).into()).unwrap();
        let contents: Vec<u8> = (0..130u8).flat_map(|i| [i; 4]).collect();
        let t = Transmit {
            destination: host.local_addr().unwrap(),
            ecn: None,
            contents: &contents,
            segment_size: Some(4),
            src_ip: None,
        };
        assert!(state.try_send((&client).into(), &t).is_err());
        send_split_if_refused(&client, &state, &t).unwrap();
        let mut got = [0; 16];
        for i in 0..130u8 {
            let n = host.recv(&mut got);
            assert_eq!(n.unwrap_or_else(|e| panic!("datagram {i}: {e}")), 4);
            assert_eq!(got[..4], [i; 4]);
        }
    }

    /// The waker ends a wait in progress with an empty batch, which holds no datagram.
    #[tokio::test]
    async fn a_quic_send_waits_only_after_the_socket_refused_one() {
        let stats = Arc::new(SharedStats::default());
        let mut poller = Box::pin(RetrySoon {
            stats: stats.clone(),
            wait: None,
        });
        let mut ready = || {
            let mut cx = Context::from_waker(std::task::Waker::noop());
            quinn::UdpPoller::poll_writable(poller.as_mut(), &mut cx).is_ready()
        };
        assert!(ready() && ready());
        stats.full.store(true, Ordering::Relaxed);
        assert!(!ready());
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(ready() && ready());
    }

    /// With video due a second of silence is a dead path. In a pause five are, and what the
    /// pause counted does not carry over.
    #[test]
    fn a_pause_may_be_silent_between_two_keep_alives() {
        let mut s = Silence::default();
        let mut dead_after =
            |quiet| (1..=60).find_map(|waits| s.waited(quiet).map(|seconds| (waits, seconds)));
        assert_eq!(dead_after(false), Some((10, 1)));
        assert_eq!(dead_after(true), Some((50, 5)));
        assert!((0..45).all(|_| s.waited(true).is_none()));
        assert!((0..9).all(|_| s.waited(false).is_none()), "a new count");
        assert_eq!(s.waited(false), Some(1));
    }

    #[test]
    fn the_waker_ends_a_wait_without_a_datagram() {
        let (_socket, media) = client_socket("127.0.0.1:0".parse().unwrap()).unwrap();
        let wake = media.waker();
        let waking = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(20));
            wake();
        });
        let started = Instant::now();
        let batch = media.wait_owned(Duration::from_secs(10)).unwrap();
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "the wake ended the wait"
        );
        assert_eq!(batch.map(|b| b.remaining(0)), Some(0));
        waking.join().unwrap();
    }

    #[test]
    fn a_refused_call_logs_once_then_waits_a_second() {
        let f = Failures::default();
        let e = std::io::Error::from(std::io::ErrorKind::BrokenPipe);
        for _ in 0..3 {
            f.note("send", &e);
        }
        assert_eq!(f.total(), 3);
        let logged = f.logged.lock().unwrap().map(|(_, n)| n);
        assert_eq!(logged, Some(1), "only the first refusal went out");
    }

    /// A requested reconnect falls due `SETTLE` later. Asking again keeps the first time, so a
    /// send refused over and over still reconnects; once taken, it is gone.
    #[test]
    fn a_reconnect_waits_for_the_path_to_settle() {
        let stats = SharedStats::default();
        let asked = Instant::now();
        stats.reconnect_soon();
        let at = stats.reconnect_at.lock().unwrap().expect("requested");
        assert!(at >= asked + SETTLE);
        stats.reconnect_soon();
        assert_eq!(*stats.reconnect_at.lock().unwrap(), Some(at));
        assert!(!stats.reconnect_due(), "nothing reconnects inside the gap");
        *stats.reconnect_at.lock().unwrap() = Some(Instant::now());
        assert!(stats.reconnect_due());
        assert!(!stats.reconnect_due(), "one request, one reconnect");
    }

    /// A path change reaches the reader, which reconnects once settled and then nudges.
    #[test]
    fn a_path_change_nudges_after_the_reconnect() {
        let (_quinn, media) = client_socket("127.0.0.1:0".parse().unwrap()).unwrap();
        let nudged = Arc::new(AtomicBool::new(false));
        let flag = nudged.clone();
        let path_changed = media.reconnector(move || flag.store(true, Ordering::Relaxed));
        path_changed();
        let deadline = Instant::now() + Duration::from_secs(5);
        while !nudged.load(Ordering::Relaxed) {
            assert!(Instant::now() < deadline, "the reader never nudged");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The reconnect clears the interface binding and connects again; neither call needs
    /// privileges, on either family.
    #[cfg(target_vendor = "apple")]
    #[test]
    fn a_reconnect_drops_the_cached_route() {
        for (bind, host) in [("0.0.0.0:0", "127.0.0.1:9"), ("[::]:0", "[::1]:9")] {
            let host: SocketAddr = host.parse().unwrap();
            let socket = UdpSocket::bind(bind).unwrap();
            socket.connect(host).unwrap();
            let stats = SharedStats::default();
            reconnect(&socket, &Arc::new(Mutex::new(Some(host))), &stats);
            assert_eq!(stats.connect_failures.total(), 0, "{host}");
            assert_eq!(socket.local_addr().unwrap().ip(), host.ip());
        }
    }

    /// An invite packet reaches neither the session nor quinn and counts as nothing, whoever
    /// sent it, and the host's media in the same read still arrives.
    #[test]
    fn the_reader_drops_invite_packets() {
        let socket = Arc::new(UdpSocket::bind("127.0.0.1:0").unwrap());
        let (tx, rx) = sync_channel(8);
        let quic = Arc::new(Mutex::new(QuicQueue {
            packets: VecDeque::new(),
            waker: None,
        }));
        let reader = Reader {
            state: Arc::new(UdpSocketState::new((&*socket).into()).unwrap()),
            socket,
            quic: quic.clone(),
            media: tx,
            pool: BufPool::new(READ_BUF, 2 * BATCH),
            stats: Arc::default(),
            peer: Peer::default(),
        };
        let at = |a: &str| a.parse::<SocketAddr>().unwrap();
        let (host, stranger) = (at("9.9.9.9:9777"), at("8.8.8.8:1"));
        reader.stats.set_host(host);
        let tag = [1; 8];
        let answers = false;
        let punch = pf_invite::Message::Punch { tag, answers }.encode();
        let video = [0; 100];
        let read = |from, segments: &[&[u8]]| {
            let stride = segments[0].len();
            let mut bufs = [segments.concat()];
            let meta = [RecvMeta {
                addr: from,
                len: bufs[0].len(),
                stride,
                ..Default::default()
            }];
            reader.route(&mut bufs, &meta, ReadStamp::default());
        };
        read(stranger, &[&punch]);
        read(host, &[&punch, &punch]);
        read(host, &[&video, &video, &punch]);
        let sizes: Vec<usize> = rx.try_iter().map(|b| b.remaining(0)).collect();
        assert_eq!(sizes, [1, 1], "the two video packets, one each");
        let counted = |n: &AtomicU64| n.load(Ordering::Relaxed);
        let stats = &reader.stats;
        assert_eq!((counted(&stats.media), counted(&stats.foreign)), (2, 0));
        assert_eq!(counted(&stats.quic) + counted(&stats.media_dropped), 0);
        assert!(quic.lock().unwrap().packets.is_empty());
        read(stranger, &[&video]);
        assert_eq!(counted(&stats.foreign), 1);
    }

    /// Only Windows' `WSAENOBUFS` is a full queue; elsewhere that number is another error.
    #[test]
    fn a_full_queue_is_windows_own_code() {
        let e = std::io::Error::from_raw_os_error(10055);
        assert_eq!(queue_full(&e), cfg!(windows));
        assert!(!queue_full(&std::io::ErrorKind::WouldBlock.into()));
    }

    #[test]
    fn first_byte_splits_media_from_quic() {
        for b in 0x00..=0x3Fu8 {
            assert!(is_media(b));
        }
        for b in 0x40..=0xFFu8 {
            assert!(!is_media(b), "{b:#x} is a QUIC first byte");
        }
        assert_eq!(
            canonical("[::ffff:10.0.0.2]:9777".parse().unwrap()),
            "10.0.0.2:9777".parse().unwrap()
        );
    }

    /// The bytes of [`invite`]'s packet.
    const INVITE_LEN: usize = 17;

    /// An invite packet that carries `id`.
    fn invite(id: u8) -> Vec<u8> {
        pf_invite::Message::Gone {
            invite_id: [id; 10],
        }
        .encode()
    }

    #[test]
    fn invites_leave_a_batch_and_the_rest_closes_up() {
        let i = |id| invite(id);
        let q = |b| vec![b; INVITE_LEN];
        let short = vec![0x4f; 9];
        type Datagrams<'a> = &'a [Vec<u8>];
        let cases: [(Datagrams, Datagrams); 9] = [
            (&[], &[]),
            (&[i(1)], &[i(1)]),
            (&[q(0x40)], &[]),
            (&[i(1), q(0x40), q(0x41)], &[i(1)]),
            (&[q(0x40), i(1), q(0x41)], &[i(1)]),
            (&[q(0x40), q(0x41), i(1)], &[i(1)]),
            (&[i(1), i(2), i(3)], &[i(1), i(2), i(3)]),
            (
                &[q(0x40), i(1), q(0x41), i(2), short.clone()],
                &[i(1), i(2)],
            ),
            (
                &[i(1), q(0x40), i(2)[..9].to_vec()],
                &[i(1), i(2)[..9].to_vec()],
            ),
        ];
        for (sent, invites) in cases {
            let mut buf = sent.concat();
            let len = buf.len();
            // What lies past `len` is an earlier read's and never a datagram.
            buf.extend(i(9));
            let mut taken = Vec::new();
            let left = take_invites(&mut buf, INVITE_LEN, len, |p| taken.push(p.to_vec()));
            assert_eq!(taken, invites, "{sent:x?}");
            let rest: Vec<_> = sent.iter().filter(|d| !invites.contains(d)).collect();
            let rest: Vec<u8> = rest.into_iter().flatten().copied().collect();
            assert_eq!(buf[..left], rest, "{sent:x?}");
        }
    }

    /// What quinn would read from `socket`, one entry per datagram, up to `last`.
    async fn quinn_reads(socket: &dyn quinn::AsyncUdpSocket, last: &[u8]) -> Vec<Vec<u8>> {
        let mut seen = Vec::new();
        let mut store = vec![vec![0u8; READ_BUF]; BATCH];
        let mut meta = [RecvMeta::default(); BATCH];
        while seen.last().is_none_or(|d| d != last) {
            let mut bufs: Vec<_> = store.iter_mut().map(|b| IoSliceMut::new(b)).collect();
            let read = std::future::poll_fn(|cx| socket.poll_recv(cx, &mut bufs, &mut meta));
            let n = tokio::time::timeout(Duration::from_secs(5), read).await;
            let n = n.expect("the last datagram arrives").unwrap();
            for (m, buf) in meta.iter().zip(&store).take(n).filter(|(m, _)| m.len > 0) {
                seen.extend(buf[..m.len].chunks(m.stride).map(<[u8]>::to_vec));
            }
        }
        seen
    }

    fn test_host_socket() -> (Arc<dyn quinn::AsyncUdpSocket>, InvitePackets, UdpSocket) {
        let host = UdpSocket::bind("127.0.0.1:0").unwrap();
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.connect(host.local_addr().unwrap()).unwrap();
        let (socket, invites) = host_socket(host, &quinn::TokioRuntime).unwrap();
        (socket, invites, peer)
    }

    /// The batch leaves as one offloaded send where the OS has one, and Linux reads it back as
    /// one buffer.
    #[tokio::test]
    async fn quinn_never_reads_an_invite_packet() {
        let (socket, mut invites, peer) = test_host_socket();
        let state = UdpSocketState::new((&peer).into()).unwrap();
        let batch = [
            invite(1),
            vec![0x40; INVITE_LEN],
            invite(2),
            vec![0xc0; INVITE_LEN],
            vec![0x41; 9],
        ];
        let batched = state.max_gso_segments() >= batch.len();
        let whole = batch.concat();
        for contents in whole.chunks(if batched { whole.len() } else { INVITE_LEN }) {
            let t = Transmit {
                destination: peer.peer_addr().unwrap(),
                ecn: None,
                contents,
                segment_size: batched.then_some(INVITE_LEN),
                src_ip: None,
            };
            state.send((&peer).into(), &t).unwrap();
        }
        let seen = quinn_reads(&*socket, &batch[4]).await;
        assert_eq!(seen, [&batch[1][..], &batch[3], &batch[4]]);
        let from = peer.local_addr().unwrap();
        for id in [1, 2] {
            assert_eq!(invites.recv().await, Some((from, invite(id))));
        }
        assert_eq!(invites.dropped(), 0);
    }

    /// Past its bound the queue keeps the oldest packets and counts the others.
    #[tokio::test]
    async fn a_full_invite_queue_drops_the_newest() {
        let (socket, mut invites, peer) = test_host_socket();
        for id in 0..INVITE_QUEUE as u8 + 10 {
            peer.send(&invite(id)).unwrap();
        }
        peer.send(&[0x40]).unwrap();
        assert_eq!(quinn_reads(&*socket, &[0x40]).await, [[0x40]]);
        assert_eq!(invites.dropped(), 10);
        drop(socket);
        for id in 0..INVITE_QUEUE as u8 {
            assert_eq!(invites.recv().await.unwrap().1, invite(id));
        }
        assert_eq!(invites.recv().await, None, "the endpoint is gone");
    }

    /// A connection opens and carries a stream while strangers send invite packets to the same
    /// socket. Each packet reaches the queue with its sender's address.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn quic_runs_while_invites_arrive() {
        use crate::quic::endpoint;
        const EACH: u8 = 40;
        let (cert, key) = endpoint::generate_identity().unwrap();
        let (server, _media, mut invites) = endpoint::server_shared_with_invites(
            "127.0.0.1:0".parse().unwrap(),
            endpoint::host_certs_minting_mldsa87(&cert, &key).unwrap(),
            Duration::from_secs(8),
            &[crate::quic::v2::registry::ALPN],
        )
        .unwrap();
        let addr = server.local_addr().unwrap();
        let strangers = [(); 3].map(|()| UdpSocket::bind("127.0.0.1:0").unwrap());
        let from: Vec<_> = strangers.iter().map(|s| s.local_addr().unwrap()).collect();
        let sending = std::thread::spawn(move || {
            for id in 0..EACH {
                for s in &strangers {
                    s.send_to(&invite(id), addr).unwrap();
                }
                std::thread::sleep(Duration::from_millis(2));
            }
        });
        let wanted = EACH as usize * from.len();
        let reading = tokio::spawn(async move {
            let mut got = Vec::new();
            while got.len() < wanted {
                let next = tokio::time::timeout(Duration::from_secs(5), invites.recv()).await;
                got.push(next.expect("every invite packet arrives").unwrap());
            }
            got
        });
        let echo = tokio::spawn(async move {
            let conn = server.accept().await.unwrap().await.unwrap();
            let (mut tx, mut rx) = conn.accept_bi().await.unwrap();
            tokio::io::copy(&mut rx, &mut tx).await.unwrap();
            tx.finish().unwrap();
            conn.closed().await;
        });
        let client = endpoint::client_insecure().unwrap();
        let conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let (mut tx, mut rx) = conn.open_bi().await.unwrap();
        let body: Vec<u8> = (0..1 << 20).map(|i| (i % 251) as u8).collect();
        let sent = body.clone();
        let upload = tokio::spawn(async move {
            tx.write_all(&sent).await.unwrap();
            tx.finish().unwrap();
        });
        assert!(rx.read_to_end(body.len()).await.unwrap() == body);
        upload.await.unwrap();
        let got = reading.await.unwrap();
        for addr in from {
            let theirs = got.iter().filter(|(a, _)| *a == addr).map(|(_, p)| p);
            assert!(theirs.eq((0..EACH).map(invite).collect::<Vec<_>>().iter()));
        }
        sending.join().unwrap();
        conn.close(0u32.into(), b"");
        echo.await.unwrap();
    }

    /// A stock quinn client greases wherever the host allows it. Toward this host it never
    /// does: no packet it sends reads as media or as an invite.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_stock_client_never_clears_the_quic_bit() {
        use crate::quic::endpoint;
        let server = endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let proxy = RebindingProxy::start(server.local_addr().unwrap());
        let client = endpoint::client_insecure().unwrap();
        let incoming = async { server.accept().await.unwrap().await.unwrap() };
        let dial = client.connect(proxy.front, "punktfunk").unwrap();
        let (host_conn, conn) = tokio::join!(incoming, dial);
        let conn = conn.unwrap();
        for i in 0..50u8 {
            conn.send_datagram(vec![i; 8].into()).unwrap();
            let got = tokio::time::timeout(Duration::from_secs(5), host_conn.read_datagram());
            assert_eq!(got.await.unwrap().unwrap(), vec![i; 8]);
        }
        // Fifty short headers crossed, each `0x40..=0x7F` with its fixed bit in place.
        let lowest = proxy.lowest_first_byte.load(Ordering::Relaxed);
        assert!((0x40..0x80).contains(&lowest), "{lowest:#x}");
    }

    type Pair = (
        quinn::Endpoint,
        std::net::UdpSocket,
        quinn::Endpoint,
        ClientMedia,
        quinn::Connection,
        quinn::Connection,
    );

    async fn pair() -> Pair {
        pair_with(|host| host).await
    }

    async fn pair_with(dial: impl FnOnce(SocketAddr) -> SocketAddr) -> Pair {
        pair_on(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), dial).await
    }

    /// A host on `ip` and a client that dials `dial(host)`: the host itself, or a proxy in
    /// front of it. The client's socket takes the family of the address it dials.
    async fn pair_on(ip: IpAddr, dial: impl FnOnce(SocketAddr) -> SocketAddr) -> Pair {
        use crate::quic::endpoint;
        let (cert, key) = endpoint::generate_identity().unwrap();
        let (server, socket) = endpoint::server_shared(
            (ip, 0).into(),
            endpoint::host_certs_minting_mldsa87(&cert, &key).unwrap(),
            Duration::from_secs(8),
            &[crate::quic::v2::registry::ALPN, b"pkf1"],
        )
        .unwrap();
        let addr = dial(server.local_addr().unwrap());
        let (client, _) = endpoint::client_shared(
            None,
            None,
            &[crate::quic::v2::registry::ALPN, b"pkf1"],
            addr.ip(),
            false,
        );
        let (client, media) = client.unwrap();
        let accept = tokio::spawn({
            let server = server.clone();
            async move { server.accept().await.unwrap().await.unwrap() }
        });
        let client_conn = client.connect(addr, "punktfunk").unwrap().await.unwrap();
        let host_conn = accept.await.unwrap();
        media.set_host(addr);
        (server, socket, client, media, host_conn, client_conn)
    }

    /// Media and QUIC cross one socket at once, and neither lands in the other's queue.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn media_and_quic_share_one_socket() {
        share_one_socket(pair().await).await;
    }

    /// [`media_and_quic_share_one_socket`] between an IPv6 host and client.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn media_and_quic_share_one_socket_over_ipv6() {
        let test = "media_and_quic_share_one_socket_over_ipv6";
        let Some(v6) = crate::quic::test_util::loopback_v6(test) else {
            return;
        };
        let pair = pair_on(v6, |host| host).await;
        assert!(
            pair.1.local_addr().unwrap().is_ipv6(),
            "media sends from IPv6"
        );
        assert!(pair.4.remote_address().is_ipv6(), "the client dialed IPv6");
        share_one_socket(pair).await;
    }

    async fn share_one_socket(pair: Pair) {
        let (_server, socket, _client, media, host_conn, client_conn) = pair;
        assert_eq!(
            crate::quic::endpoint::negotiated_alpn(&host_conn).as_deref(),
            Some(crate::quic::v2::registry::ALPN)
        );
        let sender = MediaSender::new(&socket, host_conn.clone()).unwrap();
        const N: usize = 3000;
        let packets: Vec<Vec<u8>> = (0..N)
            .map(|i| {
                let mut p = vec![(i % 16) as u8; 1100];
                p[1..9].copy_from_slice(&(i as u64).to_le_bytes());
                p
            })
            .collect();
        let quic = tokio::spawn({
            let host_conn = host_conn.clone();
            async move {
                for i in 0..300u32 {
                    let _ = host_conn.send_datagram(i.to_le_bytes().to_vec().into());
                    tokio::time::sleep(Duration::from_micros(200)).await;
                }
            }
        });
        let send = std::thread::spawn(move || {
            // 64 × 1100 B passes the 64 KiB a single offloaded send may carry.
            for chunk in packets.chunks(64) {
                let refs: Vec<&[u8]> = chunk.iter().map(|p| p.as_slice()).collect();
                let mut off = 0;
                while off < refs.len() {
                    off += sender.send_gso(&refs[off..]).unwrap();
                    if off < refs.len() {
                        std::thread::sleep(Duration::from_micros(100));
                    }
                }
                std::thread::sleep(Duration::from_micros(50));
            }
        });
        let mut seen = vec![false; N];
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let mut got = 0;
        while got < N && std::time::Instant::now() < deadline {
            let Some(batch) = media.recv_owned().unwrap() else {
                tokio::time::sleep(Duration::from_millis(1)).await;
                continue;
            };
            assert!(batch.read.is_set(), "every read is stamped");
            let mut off = 0;
            while let Some(r) = batch.at(off) {
                off = r.end;
                let p = batch.bytes(r);
                assert!(is_media(p[0]), "a QUIC packet reached the media queue");
                assert_eq!(p.len(), 1100);
                let idx = u64::from_le_bytes(p[1..9].try_into().unwrap()) as usize;
                assert_eq!(p[0] as usize, idx % 16);
                if !std::mem::replace(&mut seen[idx], true) {
                    got += 1;
                }
            }
        }
        send.join().unwrap();
        quic.await.unwrap();
        let mut datagrams = 0;
        while let Ok(Ok(_)) =
            tokio::time::timeout(Duration::from_millis(200), client_conn.read_datagram()).await
        {
            datagrams += 1;
        }
        client_conn.send_datagram(vec![7u8; 8].into()).unwrap();
        let up = tokio::time::timeout(Duration::from_secs(2), host_conn.read_datagram()).await;
        let st = media.stats();
        assert_eq!(got, N, "every media packet arrives on loopback");
        assert!(datagrams > 250, "QUIC datagrams kept flowing: {datagrams}");
        assert!(
            matches!(up, Ok(Ok(_))),
            "QUIC leaves the client after set_host"
        );
        assert_eq!(st.foreign.load(Ordering::Relaxed), 0);
        assert_eq!(st.media_dropped.load(Ordering::Relaxed), 0);
        assert!(st.quic.load(Ordering::Relaxed) > 0);
    }

    /// Media-shaped bytes from any address but the host's never reach the session.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn media_from_a_stranger_is_dropped() {
        let (_server, _socket, client, media, _host_conn, _client_conn) = pair().await;
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = SocketAddr::new(
            "127.0.0.1".parse().unwrap(),
            client.local_addr().unwrap().port(),
        );
        for _ in 0..10 {
            stranger.send_to(&[0x01; 200], to).unwrap();
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(media.recv_owned().unwrap().is_none());
        // A connected socket's kernel drops them before the demux counts them.
        let counted = if cfg!(target_vendor = "apple") { 0 } else { 10 };
        assert_eq!(media.stats().foreign.load(Ordering::Relaxed), counted);
    }

    /// A released socket has no reader left, though the endpoint and its connection live on: its
    /// clone reads what a stranger sends and answers it, also where the socket was connected.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_released_socket_serves_another_host() {
        let (_server, _socket, _client, media, _host_conn, _client_conn) = pair().await;
        let clone = media.try_clone_socket().unwrap();
        let at = ("127.0.0.1", clone.local_addr().unwrap().port());
        tokio::task::spawn_blocking(|| media.release())
            .await
            .unwrap();
        assert!(clone.peer_addr().is_err(), "still connected");
        let stranger = UdpSocket::bind("127.0.0.1:0").unwrap();
        let me = stranger.local_addr().unwrap();
        let two = Some(Duration::from_secs(2));
        clone.set_nonblocking(false).unwrap();
        clone.set_read_timeout(two).unwrap();
        stranger.set_read_timeout(two).unwrap();
        let mut buf = [0; 2048];
        for i in 0..20u8 {
            stranger.send_to(&[i], at).unwrap();
            // What the old host still sends comes in between.
            let got = loop {
                let (n, from) = clone.recv_from(&mut buf).unwrap();
                if from == me {
                    break buf[..n].to_vec();
                }
            };
            assert_eq!(got, [i], "another reader took a datagram");
            clone.send_to(&got, me).unwrap();
            let (n, from) = stranger.recv_from(&mut buf).unwrap();
            assert_eq!((&buf[..n], from.port()), (&[i][..], at.1));
        }
    }

    /// A NAT between client and host whose outside address changes on [`Self::rebind`]. The
    /// client always talks to `front`; the host sees `backs[0]`, then `backs[1]`. Once rebound,
    /// what the host sends to the old address is dropped, as by a NAT that forgot it.
    struct RebindingProxy {
        front: SocketAddr,
        backs: [SocketAddr; 2],
        rebound: Arc<AtomicBool>,
        stop: Arc<AtomicBool>,
        /// Over every packet the client sent.
        lowest_first_byte: Arc<AtomicU8>,
    }

    impl RebindingProxy {
        fn start(host: SocketAddr) -> RebindingProxy {
            let bind = |a: &str| {
                let s = UdpSocket::bind(a).unwrap();
                s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
                super::super::grow_socket_buffers(&s);
                Arc::new(s)
            };
            let front = bind("127.0.0.1:0");
            // A new IP where the OS has one (Linux answers on all of 127/8): quinn then restarts
            // MTU discovery. Elsewhere a new port, which quinn treats as a NAT rebind.
            let second = UdpSocket::bind("127.0.0.2:0")
                .map(|_| "127.0.0.2:0")
                .unwrap_or("127.0.0.1:0");
            let backs = [bind("127.0.0.1:0"), bind(second)];
            let rebound = Arc::new(AtomicBool::new(false));
            let stop = Arc::new(AtomicBool::new(false));
            let client: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
            let lowest_first_byte = Arc::new(AtomicU8::new(u8::MAX));
            let lowest = lowest_first_byte.clone();
            let mut buf = vec![0u8; 65536];
            let (f, b, r, s, c) = (
                front.clone(),
                backs.clone(),
                rebound.clone(),
                stop.clone(),
                client.clone(),
            );
            std::thread::spawn(move || {
                while !s.load(Ordering::Relaxed) {
                    if let Ok((n, from)) = f.recv_from(&mut buf) {
                        *c.lock().unwrap() = Some(from);
                        lowest.fetch_min(buf[0], Ordering::Relaxed);
                        let out = &b[r.load(Ordering::Relaxed) as usize];
                        let _ = out.send_to(&buf[..n], host);
                    }
                }
            });
            for (i, back) in backs.iter().enumerate() {
                let (f, back, r, s, c) = (
                    front.clone(),
                    back.clone(),
                    rebound.clone(),
                    stop.clone(),
                    client.clone(),
                );
                let mut buf = vec![0u8; 65536];
                std::thread::spawn(move || {
                    while !s.load(Ordering::Relaxed) {
                        let Ok((n, _)) = back.recv_from(&mut buf) else {
                            continue;
                        };
                        let live = r.load(Ordering::Relaxed) as usize == i;
                        if let (true, Some(to)) = (live, *c.lock().unwrap()) {
                            let _ = f.send_to(&buf[..n], to);
                        }
                    }
                });
            }
            RebindingProxy {
                front: front.local_addr().unwrap(),
                backs: backs.map(|s| s.local_addr().unwrap()),
                rebound,
                stop,
                lowest_first_byte,
            }
        }

        fn rebind(&self) {
            self.rebound.store(true, Ordering::Relaxed);
        }
    }

    impl Drop for RebindingProxy {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
        }
    }

    /// Media sent to the client, `count` packets tagged from `first`, until each one left.
    /// Paced at 20 packets a millisecond: the proxy's socket buffer is a default one.
    fn send_media(sender: &MediaSender, first: usize, count: usize) {
        for i in first..first + count {
            let mut p = vec![0x01u8; 1000];
            p[1..9].copy_from_slice(&(i as u64).to_le_bytes());
            while !sender.send(&p).unwrap() {
                std::thread::sleep(Duration::from_micros(100));
            }
            if i % 20 == 19 {
                std::thread::sleep(Duration::from_millis(1));
            }
        }
    }

    /// Tags of the media that reaches the client within `wait`, stopping at `want`.
    async fn receive_media(media: &ClientMedia, want: usize, wait: Duration) -> Vec<usize> {
        let deadline = std::time::Instant::now() + wait;
        let mut tags = Vec::new();
        while tags.len() < want && std::time::Instant::now() < deadline {
            let Some(batch) = media.recv_owned().unwrap() else {
                tokio::time::sleep(Duration::from_millis(1)).await;
                continue;
            };
            let mut off = 0;
            while let Some(r) = batch.at(off) {
                off = r.end;
                let p = batch.bytes(r);
                tags.push(u64::from_le_bytes(p[1..9].try_into().unwrap()) as usize);
            }
        }
        tags
    }

    /// A client whose address moves mid-session keeps its stream: the host learns the new
    /// address from the client's next packet, media follows it with no reconnect, and the
    /// client counts nothing as foreign.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn media_follows_a_client_that_moves() {
        let mut proxy = None;
        let (_server, socket, _client, media, host_conn, client_conn) = pair_with(|host| {
            let p = RebindingProxy::start(host);
            let front = p.front;
            proxy = Some(p);
            front
        })
        .await;
        let proxy = proxy.unwrap();
        let sender = MediaSender::new(&socket, host_conn.clone()).unwrap();
        assert_eq!(canonical(sender.path().unwrap().0), proxy.backs[0]);
        send_media(&sender, 0, 100);
        assert_eq!(
            receive_media(&media, 100, Duration::from_secs(5))
                .await
                .len(),
            100
        );

        proxy.rebind();
        client_conn.send_datagram(vec![7u8; 8].into()).unwrap();
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while canonical(host_conn.remote_address()) != proxy.backs[1] {
            assert!(
                std::time::Instant::now() < deadline,
                "the host never saw the move"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        // A new IP holds media for the validation window; a port-only rebind does not.
        let held = sender.path().is_none();
        assert_eq!(held, proxy.backs[0].ip() != proxy.backs[1].ip());
        let follow_by = std::time::Instant::now() + validation_hold(Duration::ZERO) * 2;
        while sender.path().is_none() {
            assert!(
                std::time::Instant::now() < follow_by,
                "media never followed"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
        assert_eq!(canonical(sender.path().unwrap().0), proxy.backs[1]);

        send_media(&sender, 100, 300);
        let tags = receive_media(&media, 300, Duration::from_secs(5)).await;
        assert_eq!(tags.len(), 300, "every packet after the move arrives");
        assert!(tags.iter().all(|&t| (100..400).contains(&t)));
        assert_eq!(media.stats().foreign.load(Ordering::Relaxed), 0);
        host_conn.send_datagram(vec![9u8; 8].into()).unwrap();
        let down = tokio::time::timeout(Duration::from_secs(2), client_conn.read_datagram()).await;
        assert!(
            matches!(down, Ok(Ok(_))),
            "QUIC still crosses after the move"
        );
        assert!(host_conn.close_reason().is_none() && client_conn.close_reason().is_none());
    }

    /// Only a new IP waits for validation, and only for the hold.
    #[test]
    fn only_a_new_ip_waits_for_validation() {
        let a: SocketAddr = "10.0.0.2:5000".parse().unwrap();
        let rebound: SocketAddr = "10.0.0.2:6000".parse().unwrap();
        let moved: SocketAddr = "10.0.1.7:5000".parse().unwrap();
        let hold = validation_hold(Duration::from_millis(10));
        // 3 × (100 + 4 × 50 + 25) ms from the fresh path, plus the margin.
        assert_eq!(hold, Duration::from_millis(1075));
        assert!(!still_validating(a, rebound, Duration::ZERO, hold));
        assert!(still_validating(a, moved, Duration::from_millis(100), hold));
        assert!(!still_validating(a, moved, hold, hold));
    }

    /// quinn-proto 0.11.19 `RttEstimator::update` and `pto_base`, which the hold must outlast.
    fn quinn_rtt(samples: &[u64]) -> (Duration, Duration) {
        let (mut smoothed, mut var) = (None::<Duration>, HOST_INITIAL_RTT / 2);
        for &ms in samples {
            let x = Duration::from_millis(ms);
            (smoothed, var) = match smoothed {
                None => (Some(x), x / 2),
                Some(s) => (Some((7 * s + x) / 8), (3 * var + s.abs_diff(x)) / 4),
            };
        }
        (smoothed.unwrap_or(HOST_INITIAL_RTT), var)
    }

    fn quinn_pto(rtt: Duration, var: Duration) -> Duration {
        rtt + (4 * var).max(Duration::from_millis(1)) + Duration::from_millis(25)
    }

    /// The hold is never shorter than the timer quinn arms on a move to a new IP:
    /// `3 × max(PTO of a fresh path, PTO of the old path)`.
    #[test]
    fn the_hold_outlasts_quinns_validation_timer() {
        // The old path is fresh: no sample yet, the RTT is the initial one.
        let fresh = 3 * quinn_pto(HOST_INITIAL_RTT, HOST_INITIAL_RTT / 2);
        assert_eq!(fresh, Duration::from_millis(975));
        assert!(validation_hold(HOST_INITIAL_RTT) >= fresh);
        // Old paths at their worst: steady, slow, a spike after calm, a flapping link.
        let mut runs: Vec<Vec<u64>> = vec![
            vec![800; 20],
            [vec![50; 20], vec![5000]].concat(),
            [vec![10; 20], vec![9000, 10, 9000]].concat(),
            (0..40).map(|i| if i % 2 == 0 { 5000 } else { 5 }).collect(),
            (1..30).map(|i| i * i).collect(),
        ];
        runs.push((0..40).map(|i| 1 + (i * 7919) % 6000).collect());
        for run in &runs {
            for n in 1..=run.len() {
                let (rtt, var) = quinn_rtt(&run[..n]);
                assert!(var <= 2 * rtt, "rttvar stays within twice the RTT");
                let quinn =
                    3 * quinn_pto(HOST_INITIAL_RTT, HOST_INITIAL_RTT / 2).max(quinn_pto(rtt, var));
                assert!(validation_hold(rtt) >= quinn, "{:?}", &run[..n]);
            }
        }
    }

    /// A lent buffer comes back on drop, and the pool never allocates past its bound.
    #[test]
    fn lent_buffers_return_and_stay_bounded() {
        let pool = BufPool::new(16, 2);
        let a = pool.take().unwrap();
        let b = pool.take().unwrap();
        assert!(pool.take().is_none(), "two buffers is the bound");
        let batch = pool.lend(a, 10, 4);
        assert_eq!(
            (batch.at(0), batch.at(8), batch.at(10)),
            (Some(0..4), Some(8..10), None)
        );
        assert_eq!(batch.remaining(4), 2);
        drop(batch);
        assert_eq!(
            pool.take().map(|v| v.len()),
            Some(16),
            "the dropped batch's buffer"
        );
        drop(b);
        assert!(
            pool.take().is_none(),
            "a buffer dropped outside a batch is gone for good"
        );
    }

    /// The DSCP mark as it arrives, read where Linux reports it.
    #[cfg(target_os = "linux")]
    mod marks {
        use super::*;
        use crate::transport::{qos::dscp_enabled_for, udp::send_with_tos, MediaClass};
        use quinn::udp::EcnCodepoint;

        /// One datagram from `socket`, which has `IP_RECVTOS` or `IPV6_RECVTCLASS` on: its
        /// length and the TOS byte or traffic class the kernel reports beside it.
        #[allow(unsafe_code)]
        fn recv_tos(socket: &UdpSocket, buf: &mut [u8]) -> std::io::Result<(usize, u8)> {
            use std::os::fd::AsRawFd;
            let mut ctrl = [0u8; 64];
            let mut iov = libc::iovec {
                iov_base: buf.as_mut_ptr().cast(),
                iov_len: buf.len(),
            };
            let mut msg = libc::msghdr {
                msg_name: std::ptr::null_mut(),
                msg_namelen: 0,
                msg_iov: &mut iov,
                msg_iovlen: 1,
                msg_control: ctrl.as_mut_ptr().cast(),
                msg_controllen: ctrl.len() as _,
                msg_flags: 0,
            };
            // SAFETY: `msg` names `iov`, `buf` and `ctrl` with their real lengths, all three
            // outlive the call, and `socket` keeps the fd open across it.
            let n = unsafe { libc::recvmsg(socket.as_raw_fd(), &mut msg, 0) };
            if n < 0 {
                return Err(std::io::Error::last_os_error());
            }
            // One control message: a word of length, level and type, then the value.
            let word = std::mem::size_of::<usize>();
            let head = std::mem::size_of::<libc::cmsghdr>();
            let len = usize::from_ne_bytes(ctrl[..word].try_into().unwrap());
            let value = match &ctrl[head..len] {
                [tos] => *tos,
                class => i32::from_ne_bytes(class.try_into().unwrap()) as u8,
            };
            Ok((n as usize, value))
        }

        /// Each datagram one way through a [`TosProxy`]: first byte, length, TOS.
        type Seen = Arc<Mutex<Vec<(u8, usize, u8)>>>;

        /// A relay between client and host that notes every datagram both ways.
        struct TosProxy {
            front: SocketAddr,
            up: Seen,
            down: Seen,
            stop: Arc<AtomicBool>,
        }

        impl TosProxy {
            /// On `host`'s address family.
            fn start(host: SocketAddr) -> TosProxy {
                let bind = || {
                    let s = UdpSocket::bind((host.ip(), 0)).unwrap();
                    s.set_read_timeout(Some(Duration::from_millis(20))).unwrap();
                    let opt = socket2::SockRef::from(&s);
                    match host {
                        SocketAddr::V4(_) => opt.set_recv_tos_v4(true).unwrap(),
                        SocketAddr::V6(_) => opt.set_recv_tclass_v6(true).unwrap(),
                    }
                    Arc::new(s)
                };
                let (front, back) = (bind(), bind());
                let client: Arc<Mutex<Option<SocketAddr>>> = Arc::default();
                let (up, down) = (Seen::default(), Seen::default());
                let stop = Arc::new(AtomicBool::new(false));
                let (f, b, seen, s, c) = (
                    front.clone(),
                    back.clone(),
                    up.clone(),
                    stop.clone(),
                    client.clone(),
                );
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 65536];
                    while !s.load(Ordering::Relaxed) {
                        let Ok((_, from)) = f.peek_from(&mut buf) else {
                            continue;
                        };
                        let Ok((n, tos)) = recv_tos(&f, &mut buf) else {
                            continue;
                        };
                        *c.lock().unwrap() = Some(from);
                        seen.lock().unwrap().push((buf[0], n, tos));
                        let _ = b.send_to(&buf[..n], host);
                    }
                });
                let (f, b, seen, s) = (front.clone(), back, down.clone(), stop.clone());
                std::thread::spawn(move || {
                    let mut buf = vec![0u8; 65536];
                    while !s.load(Ordering::Relaxed) {
                        let Ok((n, tos)) = recv_tos(&b, &mut buf) else {
                            continue;
                        };
                        seen.lock().unwrap().push((buf[0], n, tos));
                        if let Some(to) = *client.lock().unwrap() {
                            let _ = f.send_to(&buf[..n], to);
                        }
                    }
                });
                TosProxy {
                    front: front.local_addr().unwrap(),
                    up,
                    down,
                    stop,
                }
            }
        }

        impl Drop for TosProxy {
            fn drop(&mut self) {
                self.stop.store(true, Ordering::Relaxed);
            }
        }

        /// Toward a private peer, media and the host's QUIC leave marked CS5 and the client's
        /// QUIC CS6, with their ECN bits kept. A GSO group arrives as the datagrams it was
        /// built from, in order. With DSCP off for the peer every packet leaves bare
        /// ([`the_kill_switch_unmarks_the_wire`]).
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn marks_reach_the_wire() {
            marks_on(IpAddr::V4(std::net::Ipv4Addr::LOCALHOST)).await;
        }

        /// [`marks_reach_the_wire`] in traffic classes, between an IPv6 host and client.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn marks_reach_the_wire_over_ipv6() {
            let test = "marks_reach_the_wire_over_ipv6";
            if let Some(v6) = crate::quic::test_util::loopback_v6(test) {
                marks_on(v6).await;
            }
        }

        async fn marks_on(ip: IpAddr) {
            let mut proxy = None;
            let (_server, socket, _client, media, host_conn, client_conn) = pair_on(ip, |host| {
                let p = TosProxy::start(host);
                let front = p.front;
                proxy = Some(p);
                front
            })
            .await;
            let proxy = proxy.unwrap();
            let on = dscp_enabled_for(Some(proxy.front));
            let (video, uplink) = if on { (0xA0, 0xC0) } else { (0, 0) };
            let sender = MediaSender::new(&socket, host_conn.clone()).unwrap();
            let singles: Vec<Vec<u8>> = (1..=3).map(|i| vec![i; 1100]).collect();
            let group: Vec<Vec<u8>> = (4..=13)
                .map(|i| vec![i; if i == 13 { 700 } else { 1100 }])
                .collect();
            for p in &singles {
                assert!(sender.send(p).unwrap());
            }
            let refs: Vec<&[u8]> = group.iter().map(Vec::as_slice).collect();
            assert_eq!(sender.send_gso(&refs).unwrap(), group.len());
            client_conn.send_datagram(vec![7u8; 8].into()).unwrap();
            host_conn.send_datagram(vec![9u8; 8].into()).unwrap();

            let sent: Vec<Vec<u8>> = singles.into_iter().chain(group).collect();
            let mut got = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            while got.len() < sent.len() && Instant::now() < deadline {
                let Some(batch) = media.recv_owned().unwrap() else {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    continue;
                };
                let mut off = 0;
                while let Some(r) = batch.at(off) {
                    off = r.end;
                    got.push(batch.bytes(r).to_vec());
                }
            }
            assert_eq!(got, sent, "the client reads what the host sent");
            let wait = Duration::from_secs(2);
            assert!(tokio::time::timeout(wait, host_conn.read_datagram())
                .await
                .is_ok());
            assert!(tokio::time::timeout(wait, client_conn.read_datagram())
                .await
                .is_ok());

            let down = proxy.down.lock().unwrap().clone();
            let up = proxy.up.lock().unwrap().clone();
            let media_down: Vec<_> = down.iter().filter(|d| is_media(d.0)).copied().collect();
            let expect: Vec<_> = sent.iter().map(|p| (p[0], p.len(), video)).collect();
            assert_eq!(media_down, expect, "one datagram each, TOS {video:#x}");
            for (who, seen, mark) in [("host", &down, video), ("client", &up, uplink)] {
                let quic: Vec<u8> = seen
                    .iter()
                    .filter(|d| !is_media(d.0))
                    .map(|d| d.2)
                    .collect();
                assert!(
                    quic.iter().all(|tos| tos & 0xFC == mark),
                    "{who} QUIC carries {mark:#x}: {quic:x?}"
                );
                assert!(
                    quic.iter().any(|tos| tos & 3 == EcnCodepoint::Ect0 as u8),
                    "{who} QUIC keeps ECT(0): {quic:x?}"
                );
            }
        }

        /// `PUNKTFUNK_DSCP=0` leaves every packet bare: [`marks_reach_the_wire`] in a process
        /// started with it.
        #[test]
        fn the_kill_switch_unmarks_the_wire() {
            if std::env::var_os("PUNKTFUNK_DSCP").is_some() {
                return;
            }
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args([
                    "--exact",
                    "transport::shared::tests::marks::marks_reach_the_wire",
                ])
                .env("PUNKTFUNK_DSCP", "0")
                .output()
                .unwrap();
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(
                out.status.success() && stdout.contains("1 passed"),
                "{stdout}{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }

        /// The marked send's TOS (IPv4) and traffic class (IPv6) arrive as sent, from the
        /// source it names, singly and as a GSO group cut at its segment size.
        #[test]
        fn a_marked_send_keeps_its_tos_on_both_families() {
            let mut buf = vec![0u8; 65536];
            let mut families = 0;
            for ip in ["127.0.0.1", "::1"] {
                // A box without IPv6 loopback checks IPv4 only.
                let Ok(rx) = UdpSocket::bind((ip, 0)) else {
                    continue;
                };
                let to = rx.local_addr().unwrap();
                let opt = socket2::SockRef::from(&rx);
                if to.is_ipv4() {
                    opt.set_recv_tos_v4(true).unwrap();
                } else {
                    opt.set_recv_tclass_v6(true).unwrap();
                }
                rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let tx = UdpSocket::bind((ip, 0)).unwrap();
                let payload = [0x01u8; 2500];
                for (segment, lens) in [(None, &[2500][..]), (Some(1000), &[1000, 1000, 500])] {
                    let t = Transmit {
                        destination: to,
                        ecn: Some(EcnCodepoint::Ect0),
                        contents: &payload,
                        segment_size: segment,
                        src_ip: Some(to.ip()),
                    };
                    send_with_tos(&tx, &t, 0xA2).unwrap();
                    for &len in lens {
                        let got = recv_tos(&rx, &mut buf).unwrap();
                        assert_eq!(got, (len, 0xA2), "{ip}, segment {segment:?}");
                    }
                }
                families += 1;
            }
            assert!(families > 0);
        }

        /// A gathered send leaves the datagrams the send of the same packets in one buffer
        /// does, byte for byte: a run with a short last packet, a run of equal packets, and a
        /// single packet, on both families.
        #[test]
        fn a_gathered_send_matches_the_contiguous_one() {
            use crate::transport::udp::send_gathered_with_tos;
            let mut buf = vec![0u8; 65536];
            let mut families = 0;
            for ip in ["127.0.0.1", "::1"] {
                let Ok(rx) = UdpSocket::bind((ip, 0)) else {
                    continue;
                };
                let to = rx.local_addr().unwrap();
                let opt = socket2::SockRef::from(&rx);
                if to.is_ipv4() {
                    opt.set_recv_tos_v4(true).unwrap();
                } else {
                    opt.set_recv_tclass_v6(true).unwrap();
                }
                rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                let tx = UdpSocket::bind((ip, 0)).unwrap();
                let mut recv = |n: usize| -> Vec<(Vec<u8>, u8)> {
                    (0..n)
                        .map(|_| {
                            let (len, tos) = recv_tos(&rx, &mut buf).unwrap();
                            (buf[..len].to_vec(), tos)
                        })
                        .collect()
                };
                for lens in [&[1472, 1472, 1472, 300][..], &[1472; 4], &[1472]] {
                    let packets: Vec<Vec<u8>> = lens
                        .iter()
                        .enumerate()
                        .map(|(i, &n)| (0..n).map(|b| (i * 31 + b) as u8).collect())
                        .collect();
                    let segment = (packets.len() > 1).then_some(1472);
                    let whole = packets.concat();
                    let t = Transmit {
                        destination: to,
                        ecn: None,
                        contents: &whole,
                        segment_size: segment,
                        src_ip: Some(to.ip()),
                    };
                    send_with_tos(&tx, &t, 0xA0).unwrap();
                    let contiguous = recv(packets.len());
                    let iov: Vec<std::io::IoSlice> =
                        packets.iter().map(|p| std::io::IoSlice::new(p)).collect();
                    let gather = |tos| {
                        send_gathered_with_tos(&tx, to, Some(to.ip()), &iov, segment, tos).unwrap()
                    };
                    gather(0xA0);
                    let gathered = recv(packets.len());
                    // The socket's own TOS, as another session's mark leaves it, is not used.
                    let opt = socket2::SockRef::from(&tx);
                    if to.is_ipv4() {
                        opt.set_tos_v4(0xA0).unwrap();
                    } else {
                        opt.set_tclass_v6(0xA0).unwrap();
                    }
                    gather(0);
                    let bare = recv(packets.len());
                    let sent: Vec<_> = packets.iter().map(|p| (p.clone(), 0xA0)).collect();
                    let unmarked: Vec<_> = packets.into_iter().map(|p| (p, 0)).collect();
                    assert_eq!(contiguous, sent, "{ip}, {lens:?}: one datagram a packet");
                    assert_eq!(gathered, contiguous, "{ip}, {lens:?}");
                    assert_eq!(
                        bare, unmarked,
                        "{ip}, {lens:?}: TOS 0 over the socket's mark"
                    );
                }
                rx.set_nonblocking(true).unwrap();
                assert!(
                    rx.recv(&mut buf).is_err(),
                    "{ip}: no datagram beyond the packets"
                );
                families += 1;
            }
            assert!(families > 0);
        }

        /// ns per GSO group of 11 and 44 × 1472 B packets on loopback: the run copied into one
        /// buffer and sent by quinn-udp or marked, against the marked send the kernel gathers
        /// from the packets: `cargo test -p punktfunk-core --features quic --release
        /// gso_send_cost -- --ignored --nocapture`.
        #[test]
        #[ignore = "a timing that only prints"]
        fn gso_send_cost() {
            use crate::transport::udp::send_gathered_with_tos;
            use std::io::IoSlice;
            let sink = UdpSocket::bind("127.0.0.1:0").unwrap();
            let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
            let state = UdpSocketState::new((&tx).into()).unwrap();
            let to = sink.local_addr().unwrap();
            const N: u32 = 20_000;
            let time = |send: &mut dyn FnMut()| {
                let start = Instant::now();
                for _ in 0..N {
                    send();
                }
                start.elapsed().as_nanos() / u128::from(N)
            };
            for n in [11, 44] {
                let packets = vec![vec![0x01u8; 1472]; n];
                let mut staging = Vec::new();
                let mut copied = |marked: bool| {
                    staging.clear();
                    for p in &packets {
                        staging.extend_from_slice(p);
                    }
                    let t = Transmit {
                        destination: to,
                        ecn: None,
                        contents: &staging,
                        segment_size: Some(1472),
                        src_ip: Some(to.ip()),
                    };
                    if marked {
                        send_marked(&tx, &t, MediaClass::Video, || {
                            unreachable!("a loopback peer is marked")
                        })
                        .unwrap()
                    } else {
                        state.send((&tx).into(), &t).unwrap()
                    }
                };
                let mut gathered = || {
                    let mut iov = [IoSlice::new(&[]); 64];
                    for (slot, p) in iov.iter_mut().zip(&packets) {
                        *slot = IoSlice::new(p);
                    }
                    send_gathered_with_tos(&tx, to, Some(to.ip()), &iov[..n], Some(1472), 0xA0)
                        .unwrap()
                };
                for _ in 0..3 {
                    let quinn = time(&mut || copied(false));
                    let marked = time(&mut || copied(true));
                    let gathered = time(&mut gathered);
                    println!(
                        "{n} x 1472 B, ns per GSO group: copied quinn-udp {quinn}, \
                         copied marked {marked}, gathered marked {gathered}"
                    );
                }
            }
        }
    }
}
