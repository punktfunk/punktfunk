//! Native host plane: `pkf2` sessions over QUIC; `pkf1` only pairs an older client. Video,
//! audio and input ride the connection's datagrams; the data planes are threads, not async.
//! Concurrent sessions share the host-lifetime injector, mic and audio capture.
//!
//! A connection runs `serve` → `serve_connection` → admission → `run_admitted`, which runs the
//! session as phases under one `SessionScope` (`scope`): `handshake` settles the terms from one
//! `Negotiation`, `wiring` builds the channels, then the planes start: `control` (the control
//! stream and its rate table), `stream` (the video loop), `input` and `audio` (`planes`), and
//! the launch (`launch`).
//!
//! The rules:
//! - Every thread a session starts is its scope's. Teardown joins them in one order, on every
//!   exit, and a session that fails before it streams leaves the typed close to its plane.
//! - A pipeline rebuild is planned (`stream::rebuild_plan`) and performed in one place; a site
//!   only names its ask.
//! - Knobs are read once (`knobs`): the process env at start, the console's rows per session.
//!
//! Serves `~/.config/punktfunk/native-cert.pem` (shared with the mgmt API) and logs the SHA-256
//! fingerprint clients pin. Tests: `native/tests.rs`.

use anyhow::{anyhow, Context, Result};
use punktfunk_core::config::{CompositorPref, FecConfig, FecScheme, GamepadPref, Role};
use punktfunk_core::input::{InputEvent, InputKind};
use punktfunk_core::packet::{FLAG_PIC, FLAG_PROBE, FLAG_SOF};
use punktfunk_core::quic::v2::hello::{ClientHello, PadHello, Ready, ServerHello};
use punktfunk_core::quic::v2::msg as v2msg;
use punktfunk_core::quic::{
    classify, endpoint, pkf1, AccessUpdate, AckReason, BitrateChanged, ClockEcho, ClockProbe,
    GrantClass, Hello, PairRequest, PipelineGap, ProbeResult, ProbeShaped, Reconfigure,
    Reconfigured, SetBitrate, Welcome, GRANT_ALL, GRANT_CLIPBOARD, GRANT_LAUNCH,
};
use punktfunk_core::session::test_frame;
use punktfunk_core::Session;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;

pub(crate) mod accept;
// The session's control connection, whichever transport carries it (quinn or WebTransport).
pub(crate) mod link;
use crate::compositor_route::resolve_compositor;
use crate::inject::pad_kind::{resolve_gamepad, resolve_pad_kind};

mod pairing;
pub(crate) use pairing::{pair_ceremony, PairWire, Tells};

/// The session's expiry clock and live grant watch.
mod access;
use access::{access_lifecycle, remaining_secs_wire};

/// The facts of every session's frames, and each session's record of them.
pub(crate) mod abr;
mod audio;

/// Bitrate and FEC policy: resolved rates, the PyroWave pin, the encoder ceiling, adaptive FEC.
mod bitrate;
use bitrate::{adaptive_fec_for, audio_reserved_kbps};

/// Per-pad DualSense audio (0xD1 → `PAD_AUDIO_MAGIC`). The input thread spawns one
/// streamer per pad; Welcome advertises the cap via `pad_audio::host_cap`.
mod pad_audio;

mod input;
/// Per-pad motion inter-arrival ([`motion_cadence::MotionCadence`]), logged at session end.
mod motion_cadence;
/// Controller updates reaching the host ([`pad_uplink::PadUplink`]): the client → host link.
mod pad_uplink;
use input::ClientInput;

mod handshake;
pub(crate) use handshake::{redirect, rollover};
/// `PUNKTFUNK_WIRE_MTU`, the control-connection path-MTU watch, and the per-peer shard clamp.
mod wire_mtu;

/// What a session may do on the compositor its stream runs on ([`caps::LiveCaps`]).
mod caps;
mod control;
mod cursor_fwd;
/// How a session holds its display: [`geometry::Tenure`], [`geometry::Hold`].
mod geometry;

mod stream;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use stream::fake_desk;
#[cfg(target_os = "linux")]
pub(crate) use stream::vr::running as running_vr;
#[cfg(all(test, target_os = "linux"))]
pub(crate) use stream::vr::vr_host;
use stream::{
    software_stream, synthetic_abr_stream, synthetic_stream, virtual_stream, SessionContext,
    StreamCommon, SynthAbrContext,
};
mod wiring;
pub use stream::{Content, KeyframeAnswer, SynthAbrShape, DEFAULT_IDR_PCT};
use wiring::SessionWiring;
/// Every `PUNKTFUNK_*` read of the plane.
mod knobs;
/// Where a file a device sends lands.
mod sent_files;
pub(crate) use knobs::HostKnobs;
pub use knobs::Ipv6;
use knobs::SessionKnobs;
mod scope;
use scope::SessionScope;
mod planes;
use planes::PlaneEnds;
mod launch;
mod pad_session;
use crate::session_launch::SessionLaunch;
/// A locked profile: its list, or its PIN, before anything places or plays it.
mod lock;
/// A person's own Linux account: the supervisor's unlock before placement, `Left` after.
pub(crate) mod unlock;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Punktfunk1Source {
    /// Protocol-test frames; the client byte-checks the payload.
    Synthetic,
    /// Frames sized from the live wire budget, on the real paced send path. No display and no
    /// GPU: what the netem rig streams so Automatic can be judged on a shaped link. The
    /// [`SynthAbrShape`] is what it encodes, how long it holds the first frame back, and
    /// what it answers a keyframe ask with.
    SyntheticAbr(SynthAbrShape),
    /// Virtual display at the requested mode → the encoder `pf_encode` resolves for this host.
    Virtual,
    /// A moving test picture through the software H.264 encoder, unbounded. No display and no
    /// GPU: what a headless host serves so a real client can be proved against it.
    Software,
}

impl Punktfunk1Source {
    /// Whether a session on this host may open an audio capture. The two frame-arithmetic
    /// sources never do: their clients want nothing else on the wire, and a test must not reach
    /// a real device.
    pub(crate) fn captures_sound(self) -> bool {
        !matches!(
            self,
            Punktfunk1Source::Synthetic | Punktfunk1Source::SyntheticAbr(..)
        )
    }
}

pub struct Punktfunk1Options {
    pub port: u16,
    pub source: Punktfunk1Source,
    pub seconds: u32,
    pub frames: u32,
    /// `0` = serve forever.
    pub max_sessions: u32,
    /// Simultaneous streams (NVENC/GPU bound). Shared-desktop backends share host-lifetime
    /// input/audio/mic; isolated gamescope spawns do not (`design/gamescope-multiuser.md`).
    /// `0` = unlimited. An admitted session past the limit waits for a slot while its client stays.
    pub max_concurrent: usize,
    /// Paired-fingerprint gate. Implies `allow_pairing` — a host that requires pairing
    /// must still accept ceremonies.
    pub require_pairing: bool,
    /// Accept PairRequests. Default off; `require_pairing` forces this on.
    pub allow_pairing: bool,
    /// Tests: fixed PIN. `None` = a fresh random 4-digit PIN per ceremony.
    pub pairing_pin: Option<String>,
    /// Tests: store path. `None` = the default config path.
    pub paired_store: Option<std::path::PathBuf>,
    /// Disconnect-detection latency. `None` = `endpoint::DEFAULT_IDLE_TIMEOUT`. From
    /// `PUNKTFUNK_IDLE_TIMEOUT_MS`; ≥1 s floor, keep-alive scales so a live session
    /// never false-closes.
    pub idle_timeout: Option<std::time::Duration>,
    /// `_punktfunk._udp` advert. `--no-mdns` / `PUNKTFUNK_MDNS=0` skips it.
    pub mdns: bool,
    /// The IPv6 listener beside the IPv4 one, off unless the operator turned it on.
    pub ipv6: Ipv6,
}

use crate::native_pairing::{NativePairing, PairingDecision};
use crate::send_pacing::{percentile, PaceStat};
use crate::stats_recorder::StatsRecorder;

/// Bounds online PIN guessing: SPAKE2 already gives one guess per ceremony; this caps the rate.
pub(crate) const PAIRING_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(2);

/// One plane's pairing clocks, [`PAIRING_COOLDOWN`] each. Strict attempts (relayed, or from the
/// internet) run on their own, so a stranger who holds that one leaves the home network's free.
#[derive(Default)]
pub(crate) struct PairingClocks {
    strict: std::sync::Mutex<Option<std::time::Instant>>,
    local: std::sync::Mutex<Option<std::time::Instant>>,
}

impl PairingClocks {
    /// Charge one attempt from `source` to its clock. `false` while that clock still runs.
    pub(crate) fn charge(&self, source: crate::native_pairing::KnockSource) -> bool {
        let clock = match source {
            crate::native_pairing::KnockSource::Wan => &self.strict,
            crate::native_pairing::KnockSource::Lan => &self.local,
        };
        let mut last = clock.lock().unwrap_or_else(|p| p.into_inner());
        if last.is_some_and(|t| t.elapsed() < PAIRING_COOLDOWN) {
            return false;
        }
        *last = Some(std::time::Instant::now());
        true
    }
}

use punktfunk_core::quic::wall_clock_ns as now_ns;

pub fn run(opts: Punktfunk1Options) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("tokio runtime")?;
    // Standalone CLI arms at startup from the flags (PIN is logged). `serve` arms on demand.
    let np = Arc::new(NativePairing::load_with(
        opts.paired_store.clone(),
        opts.pairing_pin.clone(),
        opts.allow_pairing || opts.require_pairing,
    )?);
    // No mgmt API here, so the recorder stays disarmed (`is_armed()` is always false).
    let stats = StatsRecorder::new(crate::stats_recorder::default_dir());
    // Standalone resolves identity itself; unified `serve` does it once for both planes.
    let ident = crate::identity::load_or_adopt(&np).context("native host identity")?;
    let profiles = crate::profiles::Profiles::load_with(None, None);
    if let Err(e) = profiles.ensure_owner(&crate::identity::machine_hostname()) {
        tracing::warn!(error = %format!("{e:#}"), "owner profile not created");
    }
    profiles.share_light_seats();
    let slots = crate::session_slots::pool(opts.max_concurrent);
    let profiles = Arc::new(profiles);
    // No management API → advertise no `mgmt` port (0).
    rt.block_on(serve(
        opts, slots, 0, np, profiles, stats, ident, None, None,
    ))
}

/// [`run`] with an in-memory identity. Tests must not mint `native-cert.pem` in the real
/// config dir: a live host on the same box would adopt it and strand every pinned client.
#[cfg(test)]
fn run_ephemeral(opts: Punktfunk1Options) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .context("tokio runtime")?;
    let np = Arc::new(NativePairing::load_with(
        opts.paired_store.clone(),
        opts.pairing_pin.clone(),
        opts.allow_pairing || opts.require_pairing,
    )?);
    let stats = StatsRecorder::new(crate::stats_recorder::default_dir());
    let ident = crate::identity::ephemeral()?;
    let slots = crate::session_slots::pool(opts.max_concurrent);
    let profiles = test_profiles();
    rt.block_on(serve(
        opts, slots, 0, np, profiles, stats, ident, None, None,
    ))
}

/// A profile store in a scratch dir: tests never read or write the real `profiles.json`.
#[cfg(test)]
pub(crate) fn test_profiles() -> Arc<crate::profiles::Profiles> {
    let path = crate::test_support::scratch().join("profiles.json");
    Arc::new(crate::profiles::Profiles::load_with(Some(path), None))
}

/// Native host config when unified `serve` runs it in-process.
pub(crate) struct NativeServe {
    pub port: u16,
    /// Default on. `serve --open` turns it off. Pairing is armed on demand from the console.
    pub require_pairing: bool,
    /// Management API TCP port, advertised over mDNS and named in each `Welcome`, so a client
    /// browses the library on this IP.
    pub mgmt_port: u16,
    /// Gates `_punktfunk._udp` and GameStream `_nvstream` together. See [`Punktfunk1Options::mdns`].
    pub mdns: bool,
    /// Where the browser plane listens, or `None` when it is off — which is the default
    /// (`--webtransport` / `PUNKTFUNK_WEBTRANSPORT`). See `crate::webtransport`.
    pub webtransport_bind: Option<std::net::SocketAddr>,
}

pub(crate) fn native_serve_opts(cfg: &NativeServe) -> Punktfunk1Options {
    let knobs = HostKnobs::get();
    Punktfunk1Options {
        port: cfg.port,
        source: knobs.source,
        seconds: 7 * 24 * 3600, // 7 days: a cap, not a cut of a live stream
        frames: 0,
        max_sessions: 0,
        max_concurrent: crate::session_slots::DEFAULT_MAX_CONCURRENT,
        require_pairing: cfg.require_pairing,
        allow_pairing: false,
        pairing_pin: None,
        paired_store: None,
        idle_timeout: knobs.idle_timeout,
        mdns: cfg.mdns,
        ipv6: knobs.ipv6,
    }
}

/// Whether this host offers VR, which its advert says too. This is what the last read of the disk
/// found: a call reads no disk. `false` on the door, which runs no session.
pub(crate) fn offers_vr() -> bool {
    #[cfg(target_os = "linux")]
    {
        running_vr().is_some_and(|vr| vr.offer().load(Ordering::Relaxed))
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// Runs `wait`, which blocks this thread. One worker of the runtime polls the sockets and timers
/// for all of them, and it may be this one: it hands that to another thread first, or every
/// connection falls silent until `wait` returns.
fn off_worker(wait: &mut dyn FnMut()) {
    use tokio::runtime::{Handle, RuntimeFlavor};
    match Handle::try_current().map(|h| h.runtime_flavor()) {
        Ok(RuntimeFlavor::MultiThread) => tokio::task::block_in_place(wait),
        _ => wait(),
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn serve(
    opts: Punktfunk1Options,
    // The host's session limit. A session takes its slot once admitted (`slot_while_connected`).
    sem: Arc<tokio::sync::Semaphore>,
    mgmt_port: u16,
    np: Arc<NativePairing>,
    profiles: Arc<crate::profiles::Profiles>,
    stats: Arc<StatsRecorder>,
    // Caller-resolved so the planes cannot race the first-run mint.
    identity: crate::identity::NativeIdentity,
    // The browser plane, when the operator asked for it. Spawned from here, not joined: a browser
    // runs this plane's session on this plane's capturer, injector and session pool.
    web: Option<crate::webtransport::Plane>,
    // Kept registered at the invite server from the IPv4 socket. `None` drops invite packets.
    invites: Option<Arc<crate::invites::Invites>>,
) -> Result<()> {
    pf_paths::set_around_writes(off_worker);
    let fingerprint = endpoint::fingerprint_of_pem(&identity.cert_pem)
        .map_err(|e| anyhow!("cert fingerprint: {e}"))?;
    let pq_fingerprint = endpoint::fingerprint_of_pem(&identity.mldsa_cert_pem)
        .map_err(|e| anyhow!("ML-DSA-87 cert fingerprint: {e}"))?;
    hold_guests_kept_at_start(&np);
    np.tell_who_came_by_invite();
    // Media leaves from the socket a connection arrived on. `pkf1` stays listed for
    // [`serve_pkf1`]: an older client still pairs there, and is told to update for anything else.
    let alpns: &[&[u8]] = &[
        punktfunk_core::quic::v2::registry::ALPN,
        endpoint::QUIC_ALPN,
    ];
    let certs = identity.certs()?;
    let (ep, media_socket, invite_packets) = endpoint::server_shared_with_invites(
        ([0, 0, 0, 0], opts.port).into(),
        certs.clone(),
        opts.idle_timeout.unwrap_or(endpoint::DEFAULT_IDLE_TIMEOUT),
        alpns,
    )
    .map_err(|e| anyhow!("QUIC server endpoint: {e}"))?;
    let media_socket = Arc::new(media_socket);
    if let Some(invites) = &invites {
        tokio::spawn(crate::invites::server::run(
            invites.clone(),
            media_socket.clone(),
            invite_packets,
            crate::invites::server::REGISTER_EVERY,
        ));
    }
    // IPv6 only when the operator turned it on, on a socket of its own: a box without IPv6
    // still serves IPv4.
    let ep6 = (opts.ipv6 != Ipv6::Off)
        .then(|| {
            endpoint::server_shared(
                (std::net::Ipv6Addr::UNSPECIFIED, opts.port).into(),
                certs,
                opts.idle_timeout.unwrap_or(endpoint::DEFAULT_IDLE_TIMEOUT),
                alpns,
            )
            .map(|(ep, media)| (ep, Arc::new(media)))
            .map_err(|e| {
                tracing::warn!(error = %e, "IPv6 QUIC endpoint did not bind — serving IPv4 only")
            })
            .ok()
        })
        .flatten();
    // Bound: a test dials on this, not on a guessed delay.
    #[cfg(test)]
    let _listening = tests::Listening::on(opts.port);
    tracing::info!(
        port = opts.port,
        ipv6 = ?ep6.as_ref().map(|_| opts.ipv6),
        source = ?opts.source,
        fingerprint = %hex::encode(pq_fingerprint),
        "punktfunk host listening (QUIC) — clients pin this fingerprint"
    );
    crate::bringup::host_start_step("listening");
    crate::bringup::host_start_done();

    // The door places every connect and runs no session, so it opens no audio, input or display
    // and the senders below reach nobody.
    let door = pf_paths::seat::role().is_door();
    // VR, for as long as the host serves. A door hands every stream on.
    let vr = stream::vr::VrHost::start(HostKnobs::get().vr && !door);
    // Held for the host lifetime: dropping `_advert` unregisters.
    let offers_vr = advert_offer(door, vr.as_ref());
    let _advert = advertise(&opts, mgmt_port, [&fingerprint, &pq_fingerprint], offers_vr);

    // A sinkless capturer handed session to session (`AudioCapSlot`, `park_audio_capture`).
    let audio_cap: AudioCapSlot = Arc::new(std::sync::Mutex::new(None));
    // Host-lifetime injector shared by every session: a portal session per stream session can
    // stall EIS setup on rapid KWin reconnects. Gamepads stay per-session.
    let injector = (!door).then(crate::inject::InjectorService::start);
    let inj_sender = || {
        injector
            .as_ref()
            .map_or_else(|| std::sync::mpsc::channel().0, |i| i.sender())
    };
    // The first session's Welcome reads whether the compositor takes uinput devices. Asked
    // here, off-thread: the answer takes up to two seconds.
    #[cfg(target_os = "linux")]
    if !door && matches!(opts.source, Punktfunk1Source::Virtual) {
        std::thread::spawn(crate::inject::uinput_ask_ahead);
    }
    // A crashed host's claims left the box's audio defaults on its own nodes. Off-thread: a
    // sick PipeWire must not hold up serving; a session's claim waits on the same lock.
    if !door {
        std::thread::spawn(crate::audio::heal_audio_defaults);
    }
    // The first session reads kept encoder answers and, on Windows, finds the display driver's
    // control device open. Off-thread: each opens a driver. Linux asks the compositor for its
    // GPU first, as a handshake does.
    if !door && matches!(opts.source, Punktfunk1Source::Virtual) {
        std::thread::spawn(|| {
            #[cfg(target_os = "linux")]
            crate::session_gpu::observe_live();
            #[cfg(target_os = "windows")]
            crate::vdisplay::manager::open_ahead();
            crate::encode::warm();
        });
    }
    // Host-lifetime virtual mic ([`crate::audio::MicPump`]): 0xCB Opus → a persistent source
    // games can bind before they launch. Opens eagerly; self-heals if the backend dies.
    let mic_service = (!door).then(crate::audio::MicPump::start);
    let mic_sender = || {
        mic_service
            .as_ref()
            .map_or_else(|| std::sync::mpsc::sync_channel(1).0, |m| m.sender())
    };
    // Windows (`PUNKTFUNK_PAD_AUDIO` / `_SLOTS`): pre-provision DualSense speaker endpoints
    // once. A stored-but-not-served stamp triggers one Audiosrv restart before any session.
    // Failure logs once and leaves pads working without pad audio. A seat's pad endpoints come
    // from its listener's enumerator; the box-wide ones are the console host's.
    #[cfg(target_os = "windows")]
    if !pf_paths::seat::role().is_seat_host() {
        crate::audio::pad_endpoint::provision_at_startup(true);
    }
    // Windows: mint "Punktfunk Speakers/Microphone" (Valve streaming drivers). Best-effort;
    // without Steam's drivers the wiring plan keeps its name-based ladder. The Speakers hide
    // between captures, so Windows never defaults to the silent sink on its own.
    #[cfg(target_os = "windows")]
    crate::audio::minted::provision_at_startup(true);
    // Debounced TV-session restore on idle, not per-disconnect. Dropping this stops it.
    let _restore_worker = (!door).then(crate::vdisplay::start_restore_worker);
    if !door {
        // Take back the desk changes a crashed previous instance journaled; its gamescope
        // takeover is adopted, then swept and handed back by the startup restore. A test source
        // takes no display, and runs beside the host whose takeover it would find here.
        if matches!(opts.source, Punktfunk1Source::Virtual) {
            crate::vdisplay::reclaim_topology_journal();
            crate::vdisplay::restore_takeover_on_startup();
        }
        // Takeover needs the host user in `punktfunk`. Missing membership degrades to mirroring.
        // No-op off Linux.
        crate::vdisplay::preflight_takeover_privilege();
        // Console registry after the probed subsystems are up, so a probe never names a node
        // that was about to appear.
        crate::diagnostics::preflight();
        // After the reading, so its stale "still setting up" never lands over a pushed verdict.
        #[cfg(target_os = "windows")]
        crate::audio::pad_endpoint::on_health_change(crate::diagnostics::catalog::push_pad_audio);
        install_shutdown_restore();
    } else {
        // The door holds no session or display to give back. Its unit starts it again.
        exit_on_stop(&STOP, &STOP_CODE, |code| std::process::exit(code));
    }
    // Headless CLI: surface the PIN if armed at startup. The console arms on demand.
    let st = np.status();
    if let Some(pin) = &st.pin {
        tracing::info!(
            paired = st.paired_clients,
            require = opts.require_pairing,
            "pairing armed — enter the PIN printed on stderr to pair a client"
        );
        // A shared secret: `GET /logs` answers with every traced line. A service's stderr is a
        // log too, so a diagnostics export leaves this line out by its mark.
        eprintln!("{PIN_MARK} {pin}  (enter this on the client to pair)");
    }
    let opts = Arc::new(opts);
    if np.follows_box() {
        spawn_box_watch(np.clone(), profiles.clone());
    }

    // Each arrival runs in a task of its own: its accept in the plane's turns, then the handshake
    // and the pipeline, so a slow client never holds up the loop.
    let host = || SessionHost {
        opts: Arc::clone(&opts),
        audio_cap: audio_cap.clone(),
        inj_tx: inj_sender(),
        mic_tx: mic_sender(),
        np: np.clone(),
        profiles: profiles.clone(),
        stats: stats.clone(),
        knobs: HostKnobs::get(),
        host_fp: fingerprint,
        host_pq: pq_fingerprint,
        vr: vr.clone(),
        mgmt_port,
        invites: invites.clone(),
    };
    // Secondary tier: a port it cannot bind must not take the streaming host down. Loud, though.
    if let Some(plane) = web {
        tokio::spawn(crate::webtransport::run(plane, host(), sem.clone()));
    }
    let mut sessions = tokio::task::JoinSet::new();
    let at = Arc::new(Accepting {
        fingerprint,
        pairing_clocks: PairingClocks::default(),
        sem,
        turns: accept::Turns::default(),
        accepted: std::sync::atomic::AtomicU32::new(0),
        done: tokio::sync::Notify::new(),
        max_sessions: opts.max_sessions,
    });
    tracing::info!(
        max_concurrent = opts.max_concurrent,
        "accepting sessions (concurrent)"
    );
    loop {
        // Arrivals can be ready back to back. This lets the management API and GameStream
        // beside this loop run between them.
        tokio::task::consume_budget().await;
        // A finished task stays in the set until joined; a serving host never reaches the drain
        // below, and every client probe is a task.
        while sessions.try_join_next().is_some() {}
        // Each connection keeps its endpoint's socket for media. A closed IPv6 endpoint leaves
        // IPv4 serving.
        let (incoming, media) = tokio::select! {
            i = ep.accept() => match i {
                Some(i) => (i, media_socket.clone()),
                None => break,
            },
            Some(i) = async {
                let (ep6, media6) = ep6.as_ref()?;
                Some((ep6.accept().await?, media6.clone()))
            } => i,
            () = at.done.notified(), if at.max_sessions != 0 => break,
        };
        // The IPv6 listener answers nobody over the public internet unless the operator opened
        // it. No reply at all: a scan cannot tell it from a closed port.
        if opts.ipv6 == Ipv6::Private && crossed_public_internet(&incoming) {
            incoming.ignore();
            continue;
        }
        // A source that has not proved it can receive at the address it claims gets a Retry
        // rather than a task and a TLS handshake, so a spoofed-source flood cannot make this
        // host amplify. Costs the real client one RTT on first contact. A failed retry drops
        // `Incoming`, which refuses.
        if !incoming.remote_address_validated() {
            let _ = incoming.retry();
            continue;
        }
        let accept = at.turns.off_workers(incoming);
        sessions.spawn(serve_connection(accept, media, host(), at.clone()));
    }
    // Drain in-flight sessions (max_sessions reached or endpoint closed).
    while sessions.join_next().await.is_some() {}
    ep.wait_idle().await;
    if let Some((ep6, _)) = &ep6 {
        ep6.wait_idle().await;
    }
    Ok(())
}

/// Whether an IPv6 `incoming` may have crossed the public internet: either end is a public
/// address, or the address it was sent to is unread. An IPv4 one is never asked: that listener
/// answers every source. The first is logged for the operator, the rest at debug.
fn crossed_public_internet(incoming: &quinn::Incoming) -> bool {
    let (peer, local) = (incoming.remote_address(), incoming.local_ip());
    if peer.is_ipv4() || punktfunk_core::provenance::off_internet_v6(peer.ip(), local) {
        return false;
    }
    static TOLD: std::sync::Once = std::sync::Once::new();
    TOLD.call_once(
        || tracing::info!(%peer, "public IPv6 peer ignored — PUNKTFUNK_IPV6_PUBLIC=1 answers them"),
    );
    tracing::debug!(%peer, ?local, "public IPv6 peer ignored");
    true
}

/// The offer of VR that the advert follows: on a door the seats' ([`crate::seats::VR_OFFER`]), on
/// any other host that of its own `vr`.
fn advert_offer(door: bool, vr: Option<&Arc<stream::vr::VrHost>>) -> Arc<AtomicBool> {
    match door {
        true => Arc::clone(&crate::seats::VR_OFFER),
        false => vr.map(|v| v.offer()).unwrap_or_default(),
    }
}

/// The `_punktfunk._udp` advert, with `vr=2` while the host `offers_vr`. None on a seat host,
/// with `--no-mdns`, or when discovery fails: a client still connects by address.
fn advertise(
    opts: &Punktfunk1Options,
    mgmt_port: u16,
    [fingerprint, pq_fingerprint]: [&[u8; 32]; 2],
    offers_vr: Arc<AtomicBool>,
) -> Option<crate::discovery::Advert> {
    if pf_paths::seat::role().is_seat_host() {
        tracing::info!("seat host: no mDNS advertisement — clients arrive through the box");
        return None;
    }
    if !opts.mdns {
        tracing::info!(
            "mDNS advertisement disabled (--no-mdns / PUNKTFUNK_MDNS) — clients connect by address"
        );
        return None;
    }
    let h = crate::identity::Host::detect()
        .map_err(|e| tracing::warn!(error = %format!("{e:#}"), "host detect for mDNS failed (continuing)"))
        .ok()?;
    crate::discovery::advertise_native(
        &h.hostname,
        opts.port,
        &hex::encode(fingerprint),
        &hex::encode(pq_fingerprint),
        opts.require_pairing,
        &h.uniqueid,
        // 0 = standalone (no mgmt API) → do not advertise an `mgmt` port.
        (mgmt_port != 0).then_some(mgmt_port),
        &h.os_chain,
        offers_vr,
    )
    .map_err(
        |e| tracing::warn!(error = %format!("{e:#}"), "native mDNS advertise failed (continuing)"),
    )
    .ok()
}

/// What the accept loop shares with every connection's task.
struct Accepting {
    fingerprint: [u8; 32],
    pairing_clocks: PairingClocks,
    /// The session slots, shared with the browser plane.
    sem: Arc<tokio::sync::Semaphore>,
    /// The plane's accepts, IPv4 and IPv6 together.
    turns: accept::Turns,
    /// Handshakes that completed. `--max-sessions` counts those, not attempts, so the task that
    /// finishes the N-th one wakes the accept loop through `done`.
    accepted: std::sync::atomic::AtomicU32,
    done: tokio::sync::Notify,
    max_sessions: u32,
}

/// One connection, off the accept loop, from an accept that ran in the plane's turns: a peer that
/// stalls its handshake holds only its own task, up to the idle timeout. A pin mismatch ends
/// here, before a session slot is taken; a `pkf1` client is answered on the pairing path; a
/// session's error closes typed. `media` is the socket of the endpoint the connection arrived on.
async fn serve_connection(
    accept: accept::QuicAccept<Result<quinn::Connection, quinn::ConnectionError>>,
    media: Arc<std::net::UdpSocket>,
    host: SessionHost,
    at: Arc<Accepting>,
) {
    let conn = match accept.await {
        Ok(Ok(c)) => c,
        Ok(Err(e)) => {
            tracing::warn!(error = %e, "QUIC accept failed");
            return;
        }
        Err(e) => {
            tracing::warn!(error = %e, "QUIC accept did not run");
            return;
        }
    };
    let n = at
        .accepted
        .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        + 1;
    if at.max_sessions != 0 && n >= at.max_sessions {
        at.done.notify_one();
    }
    let peer = conn.remote_address();
    // Before the wire is looked at: a `pkf1` pairing would bind a P-256 certificate too. This
    // also covers the management lane this connection may carry.
    let refused =
        endpoint::peer_fingerprint(&conn).filter(|_| host.np.refuses_cert(presented_key(&conn)));
    if let Some(fp) = refused {
        let reason = punktfunk_core::reject::RejectReason::WireVersionMismatch;
        conn.close(reason.close_code().into(), reason.to_string().as_bytes());
        // A device this host lists is logged by name, once.
        if !host.np.note_refused(&hex::encode(fp)) {
            tracing::info!(%peer, "P-256 client certificate refused — the app needs an update");
        }
        return;
    }
    if endpoint::negotiated_alpn(&conn).as_deref() != Some(punktfunk_core::quic::v2::registry::ALPN)
    {
        serve_pkf1(conn, media, &at.fingerprint, &host.np, &at.pairing_clocks).await;
        return;
    }
    tracing::info!(%peer, "client connected");
    let conn_err = conn.clone();
    let v2 = link::V2Link::new(conn.clone(), media);
    // A seat host's records are a copy of the box's. The box confirms a device's ML-DSA-87
    // pin a moment before it redirects the device here, so that pin may be one copy away.
    let on_pin = presented_key(&conn) == Some(crate::https::KeyAlgorithm::MlDsa87);
    let v2 = match on_pin && host.np.pairing_refused() {
        true => v2.keyed_within(&host.np, TRUST_COPY_WAIT).await,
        false => v2.keyed_by(&host.np),
    };
    let link = link::SessionLink::QuicV2(conn, Arc::new(v2));
    let SessionHost {
        opts,
        audio_cap,
        inj_tx,
        mic_tx,
        np,
        profiles,
        stats,
        host_fp,
        host_pq,
        vr,
        mgmt_port,
        invites,
        ..
    } = host;
    // `serve_session` takes the slot once the peer has spoken: released while a knock is parked,
    // re-acquired on approval.
    match serve_session(
        link,
        &opts,
        &audio_cap,
        inj_tx,
        mic_tx,
        &[host_fp, host_pq],
        &np,
        &profiles,
        &at.pairing_clocks,
        invites,
        stats,
        vr,
        mgmt_port,
        at.sem.clone(),
    )
    .await
    {
        Ok(Served::Session) => tracing::info!(%peer, "session complete"),
        Ok(Served::ProbeClose) => tracing::debug!(
            %peer,
            "closed before the control handshake (reachability probe)"
        ),
        Ok(Served::Management) => tracing::debug!(%peer, "management connection closed"),
        Ok(Served::Files) => tracing::debug!(%peer, "file connection closed"),
        Ok(Served::Access) => tracing::info!(%peer, "access request answered"),
        Err(e) => {
            // Typed setup-failed close so the client does not see a bare mid-frame drop.
            // First-wins: a gate that already closed, or a peer close, makes this a no-op. A
            // person reads the user sentence and its message; the chain stays in the log.
            let detail = format!("{e:#}");
            let said = setup_failed_sentence(&e).unwrap_or_default();
            let code = punktfunk_core::reject::SETUP_FAILED_CLOSE_CODE;
            link::refuse_native(&conn_err, code, &said).await;
            tracing::warn!(%peer, error = %detail, "session ended with error")
        }
    }
}

/// Shutdown wait for the box's session to come back. Bounds a wedge; well inside systemd's
/// 90 s `TimeoutStopSec`.
#[cfg_attr(windows, allow(dead_code, reason = "the signal handler is Unix only"))]
const SHUTDOWN_RESTORE_GRACE: std::time::Duration = std::time::Duration::from_secs(20);

/// Marks the line a host armed from the command line prints its pairing PIN on.
pub(crate) const PIN_MARK: &str = "[punktfunk] pairing PIN:";

/// A stop asked from inside: `host.restart` on a host its unit, runner or login agent starts over.
static STOP: tokio::sync::Notify = tokio::sync::Notify::const_new();
/// The status a [`STOP`] exits with.
static STOP_CODE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// Stops this host as its stop signal would. A seat host gives the box back first; a door
/// holds nothing and exits at once.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
pub(crate) fn stop_self() -> Result<(), String> {
    stop_exiting(0)
}

/// [`stop_self`], exiting with `code`.
#[cfg_attr(not(any(target_os = "linux", target_os = "macos")), allow(dead_code))]
pub(crate) fn stop_exiting(code: i32) -> Result<(), String> {
    STOP_CODE.store(code, Ordering::SeqCst);
    STOP.notify_one();
    Ok(())
}

/// Runs `exit` with `code` once `stop` wakes: all a door's stop does. The door passes
/// [`STOP`] and [`STOP_CODE`].
fn exit_on_stop(
    stop: &'static tokio::sync::Notify,
    code: &'static std::sync::atomic::AtomicI32,
    exit: impl FnOnce(i32) + Send + 'static,
) {
    tokio::spawn(async move {
        stop.notified().await;
        tracing::info!("door stopping for host.restart");
        exit(code.load(Ordering::SeqCst));
    });
}

/// Catch `SIGTERM`/`SIGINT` or [`stop_exiting`], end the live sessions, give the box back, then
/// exit: 0 on a signal, the stop's code otherwise. `exit` runs no destructor, so this is where
/// the audio defaults, every display's topology restore and output, and a Game Mode takeover are
/// undone, and where a macOS host's children end. Crash-restore lives in `$XDG_RUNTIME_DIR`,
/// which logind removes with the user manager. Blocking, under [`SHUTDOWN_RESTORE_GRACE`] and
/// the children's own graces.
fn install_shutdown_restore() {
    #[cfg(unix)]
    tokio::spawn(async {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut term), Ok(mut int)) = (
            signal(SignalKind::terminate()),
            signal(SignalKind::interrupt()),
        ) else {
            tracing::warn!(
                "shutdown signal handlers did not install — a host stopped mid-takeover leaves \
                 the box's own session down until it is restarted"
            );
            return;
        };
        let (sig, code) = tokio::select! {
            _ = term.recv() => ("SIGTERM", 0),
            _ = int.recv() => ("SIGINT", 0),
            _ = STOP.notified() => ("host.restart", STOP_CODE.load(Ordering::SeqCst)),
        };
        tracing::info!(
            signal = sig,
            "host stopping — handing the box's session back"
        );
        // Beside the restore, so the runner's plugin finalizers don't wait behind it.
        #[cfg(target_os = "macos")]
        let companions = tokio::task::spawn_blocking(crate::hostsys::companions::stop);
        // Sessions end first, as a power action ends them: each client hears a typed close
        // instead of freezing on a display torn down under it.
        crate::power::set_closing(true);
        crate::session_status::stop_all_quit();
        // A VR session in bring-up has no stop flag yet: its start reads this one instead.
        stream::vr::stop_launching();
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let restore = tokio::task::spawn_blocking(|| {
            crate::audio::restore_audio_defaults();
            #[cfg(target_os = "linux")]
            crate::hostsys::desk_lock::close();
            // Monitors come back before the outputs go, and before the slower Game Mode restart.
            crate::vdisplay::registry::teardown_all();
            crate::vdisplay::restore_takeover_now();
        });
        // A SteamVR the host started ends with it.
        let steamvr = tokio::task::spawn_blocking(stream::vr::stop_on_exit);
        let both = async {
            let _ = tokio::join!(restore, steamvr);
        };
        if tokio::time::timeout(SHUTDOWN_RESTORE_GRACE, both)
            .await
            .is_err()
        {
            tracing::warn!(
                secs = SHUTDOWN_RESTORE_GRACE.as_secs(),
                "the session restore did not finish in time — exiting anyway"
            );
        }
        #[cfg(target_os = "macos")]
        let _ = companions.await;
        std::process::exit(code);
    });
}

/// Bound the control phase; an unfinished handshake would otherwise wedge the host.
const HANDSHAKE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Wait after `stop` before [`stream_session`] abandons the stream thread. A capture-loss
/// rebuild checks `stop` only between attempts, and one managed gamescope attempt waits up to
/// 45 s for its node, 90 s when the bind falls back.
const STREAM_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(90);

/// Resolves once `stop` has been set for [`STREAM_STOP_GRACE`].
/// Polled: `stop` is a plain flag shared with blocking threads (500 ms, one load).
async fn stop_overdue(stop: &AtomicBool) {
    while !stop.load(Ordering::SeqCst) {
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    }
    tokio::time::sleep(STREAM_STOP_GRACE).await;
}

/// `mode_conflict = reject` close code. Distinct from transport failure (`RejectReason::Busy`).
const REJECT_BUSY_CODE: u32 = punktfunk_core::reject::REJECT_BUSY_CLOSE_CODE;

/// A seat host's pairing store and profiles are the box's files, edited in another process.
/// Once a second while anyone listens, its live sessions hear what changed in them: a grant
/// narrowed, expired or revoked, and a profile removed. Idle, it looks every 10 s, and a new
/// subscriber wakes it at once.
fn spawn_box_watch(np: Arc<NativePairing>, profiles: Arc<crate::profiles::Profiles>) {
    tokio::spawn(async move {
        let mut known = std::collections::HashSet::new();
        loop {
            let busy = np.watched() || crate::session_status::count() > 0;
            let every = std::time::Duration::from_secs(if busy { 1 } else { 10 });
            tokio::select! {
                _ = tokio::time::sleep(every) => {}
                _ = np.subscribed() => {}
            }
            np.republish_watched();
            profiles.announce_removals(&mut known);
        }
    });
}

/// Ends the session as an operator stop when the console removes the profile it plays as, or
/// once device `fp` no longer opens it: signed out, the profile locked, a PIN's day over. The
/// lock is read once a second. The end is written before the refuse, or the connection watcher
/// would read the host's own close back as `lost`.
fn spawn_profile_watch(
    scope: &SessionScope,
    profiles: &Arc<crate::profiles::Profiles>,
    profile: String,
    fp: Option<String>,
) {
    let (conn, life) = (scope.conn().clone(), scope.life().clone());
    let profiles = Arc::clone(profiles);
    let mut removed = crate::profiles::removed();
    scope.task(async move {
        let mut tick = tokio::time::interval(std::time::Duration::from_secs(1));
        let said = loop {
            tokio::select! {
                _ = conn.closed() => return,
                id = removed.recv() => match id {
                    Ok(id) if id == profile => break Said::new(
                        "close_profile_removed",
                        "Your profile was removed by the host's owner.",
                    ),
                    Ok(_) | Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                    Err(_) => return,
                },
                _ = tick.tick() => {
                    if !lock::still_opens(&profiles, &profile, fp.as_deref()) {
                        let (id, text) = lock::SIGNED_OUT;
                        break Said::new(id, text);
                    }
                }
            }
        };
        tracing::info!(%profile, why = %said.id, "profile closed to this device — ending its session");
        life.end(crate::events::SessionEndReason::StoppedByOperator);
        let reason = punktfunk_core::reject::RejectReason::SeatUnavailable;
        conn.refuse_said(reason.close_code(), &said).await;
    });
}

/// Close as pairing not armed, in `said`'s words. A client too old to read them words the code.
async fn refuse_not_armed(conn: &link::SessionLink, said: Said) {
    let code = punktfunk_core::reject::RejectReason::PairingNotArmed.close_code();
    conn.refuse_said(code, &said).await;
}

/// Lists a device that asks for access from the internet, and says what it is told. Nobody can
/// approve such a request, so it gets no wait: the console makes a PIN for the listed device.
/// `None` for a device on the LAN, and on a seat, which lists nobody.
fn list_internet_request(
    np: &NativePairing,
    label: &str,
    fp_hex: &str,
    peer: std::net::IpAddr,
    profile: Option<&str>,
) -> Option<Said> {
    use crate::native_pairing::{classify_source, KnockSource, Via};
    if np.pairing_refused() || classify_source(Some(peer)) != KnockSource::Wan {
        return None;
    }
    np.note_pending(label, fp_hex, Some(peer), &Via::DIRECT, profile);
    Some(Said::new(
        "close_internet_listed",
        "The host now lists this device. Get a PIN for it from the host's Devices page, then pair \
         with that PIN.",
    ))
}

/// A device on the internet tried a PIN that was not made for it.
fn internet_pin() -> Said {
    Said::new(
        "close_internet_pin",
        "Over the internet, this host only takes a PIN made for this device. Open the host's link \
         on this device and request access first.",
    )
}

/// Close with the typed reject code before the session task returns `Err`. A bare drop
/// closes with code 0, which the client cannot tell from transport trouble.
async fn close_rejected(conn: &link::SessionLink, reason: punktfunk_core::reject::RejectReason) {
    let said = Said::new(&reason.message_id(), &reason.to_string());
    conn.refuse_said(reason.close_code(), &said).await;
}

/// Client close code for a deliberate quit (user "stop"). Tears the virtual display down
/// immediately, skipping the keep-alive linger. Any other close still lingers for reconnect.
const QUIT_CODE: u32 = punktfunk_core::quic::QUIT_CLOSE_CODE;

/// 2 / 6 / 8; anything else (older client, garbage) becomes stereo. Both backends can
/// produce the count; fewer real sink channels just carry up/downmixed content.
fn resolve_audio_channels(requested: u8) -> u8 {
    punktfunk_core::audio::normalize_channels(requested)
}

use crate::audio::AudioCapSlot;

/// Park an unpaired knock for console Approve. QUIC keep-alive (under the idle timeout,
/// `endpoint::stream_transport_idle`) holds the path; approval streams with no reconnect.
/// Under the pending TTL (`native_pairing::approval::PENDING_TTL`).
const PENDING_APPROVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

/// How often a parked `punktfunk/2` knock is told the host is still deciding.
const PENDING_EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// [`wait_for_approval`], then a session slot like any fresh client's (waits if busy).
///
/// `Ok(Ok(_))` is an admission with its slot. `Ok(Err(reason))` is the refusal to send.
/// `Err` means the client left before a decision.
pub(crate) async fn park_knock(
    conn: &link::SessionLink,
    send: Option<&mut link::CtlSend>,
    np: &NativePairing,
    label: &str,
    fp_hex: &str,
    first: &ClientHello,
    sem: &Arc<tokio::sync::Semaphore>,
) -> Result<Result<tokio::sync::OwnedSemaphorePermit, punktfunk_core::reject::RejectReason>> {
    if let Err(reason) = wait_for_approval(conn, send, np, label, fp_hex, first).await? {
        return Ok(Err(reason));
    }
    Ok(Ok(slot_while_connected(conn, sem).await?))
}

/// A session slot, waited for only while the client is still there. A waiter that left must not
/// take a slot, and with it, under `mode_conflict = steal`, another session's display.
pub(crate) async fn slot_while_connected(
    conn: &link::SessionLink,
    sem: &Arc<tokio::sync::Semaphore>,
) -> Result<tokio::sync::OwnedSemaphorePermit> {
    tokio::select! {
        biased;
        _ = conn.closed() => anyhow::bail!("client disconnected while waiting for a session slot"),
        p = sem.clone().acquire_owned() => Ok(p.expect("session semaphore is never closed")),
    }
}

/// How long a seat host waits for a device the box admitted to reach its copy of the box's
/// pairings. The supervisor copies them every 2 s; the box redirects at once.
const TRUST_COPY_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Park an unpaired knock until the console decides, holding no session slot. A
/// `punktfunk/2` client hears `Pending` on `v2` meanwhile, every [`PENDING_EVERY`]. A seat host
/// parks nothing: it admits a device once the box's pairing reaches it, within
/// [`TRUST_COPY_WAIT`], and refuses one the box never paired.
///
/// `Ok(Ok(()))` is an admission. `Ok(Err(reason))` is the refusal to send. `Err` means the
/// client left before a decision.
pub(crate) async fn wait_for_approval(
    conn: &link::SessionLink,
    mut send: Option<&mut link::CtlSend>,
    np: &NativePairing,
    label: &str,
    fp_hex: &str,
    first: &ClientHello,
) -> Result<Result<(), punktfunk_core::reject::RejectReason>> {
    use punktfunk_core::reject::RejectReason;
    if np.pairing_refused() {
        if np.admits_within(fp_hex, TRUST_COPY_WAIT).await {
            tracing::info!(name = %label, fingerprint = %fp_hex,
                "the box's pairing reached this seat — admitting session");
            return Ok(Ok(()));
        }
        tracing::info!(name = %label, fingerprint = %fp_hex,
            "unpaired device knocked on a seat — it pairs with the box");
        return Ok(Err(RejectReason::PairingNotArmed));
    }
    tracing::info!(name = %label, fingerprint = %fp_hex,
        "unpaired device knocked — parking connection for delegated approval in the console");
    // QUIC-validated source IP for the pending per-source cap; a page server's relay or an
    // unfamiliar page makes the knock strict. Knock generation makes this connection the one an approval admits —
    // siblings must not all start a session.
    let knock_seq = np.note_pending(
        label,
        fp_hex,
        Some(conn.remote_address().ip()),
        conn.via(),
        first.profile.as_deref(),
    );
    if let Some((_, pin)) = proven_offer(conn, first) {
        np.note_offer(fp_hex, knock_seq, pin);
    }
    let wait = np.wait_for_decision(fp_hex, knock_seq, PENDING_APPROVAL_WAIT);
    tokio::pin!(wait);
    // The console shows the code of `fp_hex`, so the device shows that one too.
    let parked = v2msg::Pending {
        device: punktfunk_core::fp::parse_hex32(fp_hex),
    };
    let mut pending = tokio::time::interval(PENDING_EVERY);
    let decision = loop {
        tokio::select! {
            d = &mut wait => break d,
            _ = conn.closed() => anyhow::bail!("client disconnected before pairing approval"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold this arm, and the decision and
                // close arms with it, past every wait.
                if let Some(w) = send.as_deref_mut() {
                    let sent = punktfunk_core::quic::v2::io::send(w, &parked);
                    if !matches!(tokio::time::timeout(PENDING_EVERY, sent).await, Ok(Ok(_))) {
                        anyhow::bail!("client stopped reading while its pairing approval was pending");
                    }
                }
            }
        }
    };
    let reason = match decision {
        PairingDecision::Approved => {
            tracing::info!(name = %label, fingerprint = %fp_hex,
                "device approved in console — admitting session (no reconnect)");
            return Ok(Ok(()));
        }
        PairingDecision::Denied => RejectReason::Denied,
        // The device can knock again.
        PairingDecision::TimedOut => RejectReason::ApprovalTimeout,
        // Only the newest connection from a device is admitted on approval.
        PairingDecision::Superseded => RejectReason::Superseded,
    };
    Ok(Err(reason))
}

/// A QUIC handshake that closes code 0 with no control stream is a reachability probe
/// (`punktfunk reachable` / hosts-page pips). Log at debug, not warn.
pub(crate) enum Served {
    Session,
    ProbeClose,
    Management,
    /// A connection that carried a device's sent files.
    Files,
    /// An access-only hello, answered without a session.
    Access,
}

/// A close reason a person reads: its English, the host message it is (`close_*`,
/// `reject_*`, `apierr_*`; empty for none), and that message's placeholder values. The close
/// carries the English alone; the `Refused` frame before it carries all three.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Said {
    pub(crate) text: String,
    pub(crate) id: String,
    pub(crate) params: Vec<(String, String)>,
}

impl Said {
    pub(crate) fn new(id: &str, text: &str) -> Self {
        Said {
            text: text.to_string(),
            id: id.to_string(),
            params: Vec::new(),
        }
    }

    /// Fills the placeholder `name`.
    pub(crate) fn param(mut self, name: &str, value: impl ToString) -> Self {
        self.params.push((name.to_string(), value.to_string()));
        self
    }

    /// The `Refused` frame a client reads for a close with `code` and these words, the
    /// English cut to the wire's bound.
    pub(crate) fn refused(&self, code: u32) -> punktfunk_core::quic::Refused {
        let params: Vec<(&str, &str)> = self
            .params
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let mut cut = self
            .text
            .len()
            .min(punktfunk_core::quic::REFUSED_REASON_MAX);
        while !self.text.is_char_boundary(cut) {
            cut -= 1;
        }
        punktfunk_core::quic::Refused {
            code,
            reason: self.text[..cut].to_string(),
            ..Default::default()
        }
        .worded(&self.id, &params)
    }

    /// Whether these words name a message other than `code`'s own `reject_*`, which a native
    /// client words from the code alone.
    pub(crate) fn says_more(&self, code: u32) -> bool {
        let own = punktfunk_core::reject::RejectReason::from_close_code(code)
            .map(|reason| reason.message_id());
        !self.id.is_empty() && own.as_deref() != Some(self.id.as_str())
    }
}

/// No GPU encoder for the session: a pipeline that did not build on a GPU whose probe found
/// none, or a host that offers no codec. A client reads `close_gpu_no_encoder` for it.
#[derive(Debug)]
pub(crate) struct NoEncoder;

impl std::fmt::Display for NoEncoder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the session GPU has no video encoder")
    }
}

/// The words a person reads when setup fails, or `None` where the host has no
/// wording better than the client's own generic one. Every close that carries text
/// goes through here: the reason bytes reach a user, and an `anyhow` chain is
/// operator register.
///
/// `downcast_ref` walks the context chain, so a failure keeps its sentence however
/// deep under `.context()` it was raised.
pub(crate) fn setup_failed_sentence(e: &anyhow::Error) -> Option<Said> {
    if let Some(m) = e.downcast_ref::<pf_vdisplay::monitors::MonitorNotFound>() {
        let (id, params) = m.message();
        return Some(
            params
                .into_iter()
                .fold(Said::new(id, &m.user_message()), |said, (name, value)| {
                    said.param(name, value)
                }),
        );
    }
    #[cfg(target_os = "linux")]
    if let Some(d) = e.downcast_ref::<crate::compositor_route::DesktopCantStream>() {
        return Some(d.words());
    }
    #[cfg(target_os = "linux")]
    if let Some(n) = e.downcast_ref::<pf_vdisplay::NoVirtualOutputs>() {
        return Some(Said::new("close_niri_no_outputs", n.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(n) = e.downcast_ref::<pf_vdisplay::NoVulkanDriver>() {
        return Some(Said::new("close_gamescope_no_vulkan", n.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(g) = e.downcast_ref::<pf_vdisplay::GpuNeedsReset>() {
        return Some(Said::new("close_gamescope_gpu_reset", g.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(s) = e.downcast_ref::<pf_vdisplay::SteamStillRunning>() {
        return Some(Said::new("close_steam_still_running", s.user_message()));
    }
    #[cfg(target_os = "linux")]
    if let Some(m) = e.downcast_ref::<pf_vdisplay::UmbrielIpcMismatch>() {
        return Some(Said::new("close_umbriel_mismatch", m.user_message()));
    }
    // Umbriel, mango and Aqueous are the Linux backends whose outputs have no PipeWire node. The
    // backend in use says which one refused.
    #[cfg(target_os = "linux")]
    if e.downcast_ref::<pf_capture::NoPipeWireNode>().is_some() {
        if crate::vdisplay::in_use() == Some(crate::vdisplay::Compositor::Mango) {
            return Some(Said::new(
                "close_mango_no_capture",
                "The host can't stream this mango session without a GPU encoder.",
            ));
        }
        if crate::vdisplay::in_use() == Some(crate::vdisplay::Compositor::Aqueous) {
            return Some(Said::new(
                "close_aqueous_no_capture",
                "The host can't stream this Aqueous session without a GPU encoder.",
            ));
        }
        return Some(Said::new(
            "close_umbriel_no_capture",
            "The host can't stream this Umbriel session without a GPU encoder.",
        ));
    }
    #[cfg(target_os = "linux")]
    if e.downcast_ref::<pf_capture::SharedCaptureTaken>().is_some() {
        return Some(Said::new(
            "close_join_other_codec",
            "Couldn't join the shared screen — it streams in a format this device's video codec \
             can't use. Set the same video codec on both devices, then join again.",
        ));
    }
    if e.downcast_ref::<pf_capture::NotShared>().is_some() {
        return Some(Said::new(
            "close_join_not_shared",
            "Couldn't join the shared screen — the first device connected before the screen could \
             be shared. After that device connects again, join again.",
        ));
    }
    #[cfg(target_os = "macos")]
    if let Some(n) = e.downcast_ref::<pf_capture::NoScreenRecording>() {
        return Some(Said::new("close_no_screen_recording", n.user_message()));
    }
    if let Some(r) = e.downcast_ref::<stream::vr::VrRefusal>() {
        return Some(r.words());
    }
    if let Some(d) = e.downcast_ref::<pf_vdisplay::DisplayAsleep>() {
        return Some(Said::new("close_display_asleep", &d.user_message()));
    }
    // Last: a build on a GPU with no encoder can fail earlier, for a cause with its own words.
    if e.downcast_ref::<NoEncoder>().is_some() {
        return Some(Said::new(
            "close_gpu_no_encoder",
            "The graphics card that draws the host's picture has no video encoder the host can \
             use. The host's owner can install that card's video encoding driver to fix it.",
        ));
    }
    None
}

/// Handshake → input/audio → data plane. RAII teardown. A first-message PairRequest is
/// the pairing ceremony instead, and an access-only hello ends at the pairing gate.
// One session's whole context, threaded down rather than bundled: every argument is owned by a
// different part of the host and none of them share a lifetime.
#[allow(clippy::too_many_arguments)]
async fn serve_session(
    conn: link::SessionLink,
    opts: &Arc<Punktfunk1Options>,
    audio_cap: &AudioCapSlot,
    inj_tx: crate::inject::InputSender,
    mic_tx: std::sync::mpsc::SyncSender<crate::audio::MicFrame>,
    &[host_fp, host_pq]: &[[u8; 32]; 2],
    np_arc: &Arc<NativePairing>,
    profiles: &Arc<crate::profiles::Profiles>,
    pairing_clocks: &PairingClocks,
    invites: Option<Arc<crate::invites::Invites>>,
    stats: Arc<StatsRecorder>,
    vr: Option<Arc<stream::vr::VrHost>>,
    mgmt_port: u16,
    // The session slots. An unpaired knock releases its slot while parked, re-acquires on approval.
    sem: Arc<tokio::sync::Semaphore>,
) -> Result<Served> {
    let np: &NativePairing = np_arc;
    let (mut send, mut recv) = match tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.accept_bi())
        .await
        .map_err(|_| anyhow!("control stream timeout"))??
    {
        // Clean close before any control stream: reachability probe ([`Served::ProbeClose`]).
        link::Accepted::ProbeClose => return Ok(Served::ProbeClose),
        // Before the session slot: a management connection streams nothing.
        link::Accepted::Management(send, recv) => {
            let ip = conn
                .local_ip()
                .unwrap_or(std::net::Ipv4Addr::UNSPECIFIED.into());
            let local = std::net::SocketAddr::new(ip, opts.port);
            // A paired device's connections count against it, not its address: a home LAN on
            // IPv6 is one /64.
            let device = conn
                .peer_fingerprint()
                .map(hex::encode)
                .filter(|fp| np.effective(fp, crate::clock::unix_secs()).is_some());
            let quic = conn.quic().clone();
            crate::webtransport::mgmt::serve_quic(quic, (send, recv), local, device).await?;
            return Ok(Served::Management);
        }
        // Before the session slot: the files belong to a session that holds one.
        link::Accepted::Files(send, recv) => {
            pf_clipboard::receive::serve(conn.quic().clone(), (send, recv)).await;
            return Ok(Served::Files);
        }
        link::Accepted::Stream(send, recv) => (send, link::CtlReader::new(recv)),
    };
    let (ty, body) = tokio::time::timeout(HANDSHAKE_TIMEOUT, recv.read_frame())
        .await
        .map_err(|_| anyhow!("first message timeout"))??;
    if let Ok(req) = v2msg::decode::<PairRequest>(ty, &body) {
        let wire = pairing::PairWire::V2 { send, recv };
        // SPAKE2 binds the certificate this dial was served, and the device saw only that one.
        let host = match conn.on_mldsa87() {
            true => (&host_pq, pairing::Tells::Name(&host_fp)),
            false => (&host_fp, pairing::Tells::Pin(&host_pq)),
        };
        return serve_pairing(&conn, wire, req, host, np, pairing_clocks).await;
    }
    // A pad hello asks for a session with no picture ([`pad_session`]).
    let (first, pad) = match v2msg::decode::<PadHello>(ty, &body) {
        Ok(pad) => (pad.0, true),
        Err(_) => (
            v2msg::decode::<ClientHello>(ty, &body)
                .map_err(|e| anyhow!("ClientHello decode: {e:?}"))?,
            false,
        ),
    };

    // A slot only once the peer has spoken: one that stalls the handshake holds none, so it
    // cannot queue paired clients behind it. A full host still accepts, so the waiter sees a
    // live path (keep-alive) instead of a silent dial timeout. An access-only hello never
    // takes one, so a busy host or seat cannot turn it away, and a pad session has no encoder
    // to take one for.
    let access_only = first.access_only && !pad;
    let slotless = access_only || pad;
    let mut permit = match slotless {
        true => None,
        false => Some(slot_while_connected(&conn, &sem).await?),
    };
    // Pairing gate outside the handshake future: approval wait must not be bound by
    // HANDSHAKE_TIMEOUT, and the NVENC permit is released while parked.
    if opts.require_pairing {
        let gate_hello = &first.hello;
        let fp = conn.peer_fingerprint();
        // `admits`, not `is_paired`: an expired record is listed but not authorized, so it
        // knocks like an unpaired device and re-approval is the re-grant.
        let paired = fp
            .as_ref()
            .map(|fp| {
                np.admits(&hex::encode(fp), crate::clock::unix_secs())
                    .is_some()
            })
            .unwrap_or(false);
        // The operator may have approved this device's knock through an invite. That approval
        // names a certificate, and this handshake proved the one `presented_fingerprint` names.
        let authorized = match (&invites, conn.presented_fingerprint(), &fp) {
            (Some(invites), Some(proven), Some(record)) => {
                invites.admit(&proven, record, paired).await
            }
            _ => paired,
        };
        if let Some(fp) = fp.filter(|_| authorized && !paired) {
            np.note_mldsa87(&conn, &hex::encode(fp));
        }
        if !authorized {
            // A certificate its record's pin retired proves nothing. A device that offers that pin
            // lost its copy of the host's and dials with it. One that offers another pairs again.
            // One that offers none is an older build. Runs only while the host admits P-256,
            // which `REFUSE_P256` ends.
            if let Some(retired) = conn.presented_fingerprint().filter(|_| fp.is_none()) {
                use punktfunk_core::reject::RejectReason;
                let reason = match first.rollover.as_ref().map(|o| o.pin) {
                    Some(pin) if np.pinned_to(&retired, &pin) => {
                        rollover(&conn, &mut send, &host_pq).await;
                        RejectReason::WireVersionMismatch
                    }
                    Some(_) => RejectReason::PairAgain,
                    None => RejectReason::WireVersionMismatch,
                };
                close_rejected(&conn, reason).await;
                anyhow::bail!("a device's retired P-256 certificate refused");
            }
            // Anonymous: no identity to approve. PIN ceremony is the way in.
            let Some(fp) = fp else {
                close_rejected(
                    &conn,
                    punktfunk_core::reject::RejectReason::IdentityRequired,
                )
                .await;
                anyhow::bail!(
                    "unpaired anonymous client rejected (this host requires pairing — present a \
                     client identity and approve it in the console, or run the PIN ceremony)"
                );
            };
            let fp_hex = hex::encode(fp);
            // A host that admits P-256 names a record by that certificate, so an ML-DSA-87
            // one no record knows is sent to knock with it. A host that refuses P-256 parks
            // this one, and the record is named by it. A client that would show its P-256 code
            // meanwhile is sent there too, and tells its user to pair again.
            let p256 = Some(crate::https::KeyAlgorithm::P256);
            let shows_code = first
                .features
                .has(punktfunk_core::quic::v2::registry::FEATURE_DEVICE_CODE);
            if conn.on_mldsa87() && !np.listed(&fp_hex) && !(np.refuses(p256) && shows_code) {
                let reason = punktfunk_core::reject::RejectReason::PairingNotArmed;
                close_rejected(&conn, reason).await;
                anyhow::bail!("an unknown ML-DSA-87 certificate refused");
            }
            // Sanitize the wire name before log/console (escapes / bidi). Empty → fingerprint label.
            let label = crate::native_pairing::sanitize_device_name(
                gate_hello.name.as_deref().unwrap_or(""),
                &fp_hex,
            );
            drop(permit);
            let asked = first.profile.as_deref();
            let peer = conn.remote_address().ip();
            if let Some(said) = list_internet_request(np, &label, &fp_hex, peer, asked) {
                refuse_not_armed(&conn, said).await;
                anyhow::bail!(
                    "a request from the internet needs a PIN — click Pair with PIN on the row of \
                     {label} ({fp_hex}) on the console's Devices page"
                );
            }
            let decision = if slotless {
                wait_for_approval(&conn, Some(&mut send), np, &label, &fp_hex, &first)
                    .await?
                    .map(|()| None)
            } else {
                park_knock(&conn, Some(&mut send), np, &label, &fp_hex, &first, &sem)
                    .await?
                    .map(Some)
            };
            permit = match decision {
                Ok(permit) => permit,
                Err(reason) => {
                    close_rejected(&conn, reason).await;
                    anyhow::bail!("pairing request refused: {reason}");
                }
            };
            np.note_mldsa87(&conn, &fp_hex);
        }
    }
    if access_only {
        // A request for access moves a device to its ML-DSA-87 certificate without a stream: the
        // answer comes first, the grant on the dial that follows it. Runs only while the host
        // admits P-256, which `REFUSE_P256` ends.
        if let Some(host_pq) = hold_offered_pin(np, &host_pq, &conn, &first) {
            rollover(&conn, &mut send, &host_pq).await;
        }
        conn.refuse(
            punktfunk_core::reject::ACCESS_GRANTED_CLOSE_CODE,
            "access granted",
        )
        .await;
        return Ok(Served::Access);
    }
    // Admitted. From here the session is the same on every carrier.
    let host = SessionHost {
        opts: Arc::clone(opts),
        audio_cap: audio_cap.clone(),
        inj_tx,
        mic_tx,
        np: np_arc.clone(),
        profiles: profiles.clone(),
        stats,
        knobs: HostKnobs::get(),
        host_fp,
        host_pq,
        vr,
        mgmt_port,
        invites,
    };
    let Some(permit) = permit else {
        // A controller reaches a person's desk only where a stream would. As for a stream, only
        // a paired device's ask to take it over counts.
        #[cfg(target_os = "linux")]
        {
            let listed = |fp: [u8; 32]| np.listed(&hex::encode(fp));
            let asked = first.take_over && conn.peer_fingerprint().is_some_and(listed);
            crate::hostsys::desk_lock::check(&conn, asked).await?;
        }
        return pad_session::run(conn, send, recv, first, &host).await;
    };
    let data_plane = DataPlane::Shared(
        conn.v2()
            .context("the native plane admitted a link with no punktfunk/2 state")?
            .clone(),
    );
    run_admitted(conn, send, recv, first, &host, data_plane, permit).await
}

/// A `PairRequest` on `conn`, answered by the address it came from. Pairing is its own
/// connection; no session follows on it. `host` is the certificate this connection was served,
/// and what the result tells the device beside its outcome.
async fn serve_pairing<W, R>(
    conn: &link::SessionLink,
    wire: pairing::PairWire<W, R>,
    req: PairRequest,
    host: (&[u8; 32], pairing::Tells<'_>),
    np: &NativePairing,
    pairing_clocks: &PairingClocks,
) -> Result<Served>
where
    W: tokio::io::AsyncWrite + Unpin,
    R: tokio::io::AsyncRead + Unpin,
{
    let peer = conn.remote_address();
    serve_pairing_from(conn, wire, req, host, np, pairing_clocks, peer).await
}

/// The PIN gate, then the ceremony, for a device at `peer`. The address picks the rate clock and
/// decides whether the device is on the internet.
async fn serve_pairing_from<W, R>(
    conn: &link::SessionLink,
    wire: pairing::PairWire<W, R>,
    req: PairRequest,
    host: (&[u8; 32], pairing::Tells<'_>),
    np: &NativePairing,
    pairing_clocks: &PairingClocks,
    peer: std::net::SocketAddr,
) -> Result<Served>
where
    W: tokio::io::AsyncWrite + Unpin,
    R: tokio::io::AsyncRead + Unpin,
{
    // Fingerprint-bound PIN window: only this device may consume (or burn) it. Pairing binds the
    // certificate presented: a new record's name, or the pin of the record it pairs again.
    let Some(client_fp) = conn.presented_fingerprint() else {
        close_rejected(conn, punktfunk_core::reject::RejectReason::IdentityRequired).await;
        anyhow::bail!("pairing requires the client to present a certificate");
    };
    let client_fp_hex = hex::encode(client_fp);
    // The class is free to compute and tells the peer nothing, so it picks the clock. The charge
    // comes before arming is consulted, on every outcome: otherwise "is pairing armed?" is a free
    // oracle. A spam of strict attempts holds only the strict clock.
    let source = crate::native_pairing::classify_source(Some(peer.ip()));
    if !pairing_clocks.charge(source) {
        close_rejected(
            conn,
            punktfunk_core::reject::RejectReason::PairingRateLimited,
        )
        .await;
        anyhow::bail!("pairing rate-limited — retry shortly");
    }
    // Live PIN per attempt so a lapsed window no longer pairs; honor fingerprint binding
    // and the address the knock came from.
    let pin = match np.pin_for_attempt(&client_fp_hex, source) {
        crate::native_pairing::PinAttempt::Pin(pin) => pin,
        crate::native_pairing::PinAttempt::Disarmed => {
            // The same words as `UnboundForWan`: a stranger must not learn whether a window is open.
            if source == crate::native_pairing::KnockSource::Wan {
                refuse_not_armed(conn, internet_pin()).await;
            } else {
                close_rejected(conn, punktfunk_core::reject::RejectReason::PairingNotArmed).await;
            }
            anyhow::bail!("pairing not armed (arm it in the console or with `ctl pair arm`)")
        }
        // Armed for a different device: reject without the ceremony so this does not burn the window.
        crate::native_pairing::PinAttempt::BoundToOther => {
            close_rejected(
                conn,
                punktfunk_core::reject::RejectReason::PairingBoundToOtherDevice,
            )
            .await;
            anyhow::bail!(
                "pairing is armed for a different device — this attempt does not consume the window"
            )
        }
        // An open window is for the device in the operator's hands. This one is on the
        // internet, so it reads as not armed and the window survives for its owner.
        crate::native_pairing::PinAttempt::UnboundForWan => {
            refuse_not_armed(conn, internet_pin()).await;
            anyhow::bail!(
                "a PIN for any device is refused from the internet — open this host's link on the \
                 device ({client_fp_hex}), request access there, then click Pair with PIN on its \
                 row on the console's Devices page"
            )
        }
    };
    pair_ceremony(conn, wire, req, &client_fp, host, np, &pin)
        .await
        .map(|()| Served::Session)
}

/// The key type of the client certificate `conn` presented.
fn presented_key(conn: &quinn::Connection) -> Option<crate::https::KeyAlgorithm> {
    let certs = conn
        .peer_identity()?
        .downcast::<Vec<rustls::pki_types::CertificateDer<'static>>>()
        .ok()?;
    crate::https::cert_key_algorithm(certs.first()?)
}

/// A `pkf1` dial, which gets here only while the host admits P-256: every such client has a P-256
/// certificate, and `REFUSE_P256` ends that before. A client that pairs reaches the PIN ceremony,
/// in that wire's framing. Any other dial is closed with the wire-version code, which the client
/// shows as "update both".
async fn serve_pkf1(
    conn: quinn::Connection,
    media_socket: Arc<std::net::UdpSocket>,
    host_fp: &[u8; 32],
    np: &NativePairing,
    pairing_clocks: &PairingClocks,
) {
    let peer = conn.remote_address();
    let first = async {
        let (send, mut recv) = conn.accept_bi().await?;
        let first = pkf1::read(&mut recv).await?;
        anyhow::Ok((send, recv, first))
    };
    if let Ok(Ok((send, recv, first))) = tokio::time::timeout(HANDSHAKE_TIMEOUT, first).await {
        if let Ok(req) = PairRequest::decode_pkf1(&first) {
            let link = link::SessionLink::QuicV2(
                conn.clone(),
                Arc::new(link::V2Link::new(conn.clone(), media_socket)),
            );
            let wire = pairing::PairWire::Pkf1 { send, recv };
            let host = (host_fp, pairing::Tells::Nothing);
            match serve_pairing(&link, wire, req, host, np, pairing_clocks).await {
                Ok(_) => tracing::info!(%peer, "pairing over punktfunk/1 complete"),
                Err(e) => {
                    tracing::warn!(%peer, error = %format!("{e:#}"), "pairing over punktfunk/1 failed")
                }
            }
            return;
        }
    }
    let reason = punktfunk_core::reject::RejectReason::WireVersionMismatch;
    conn.close(reason.close_code().into(), reason.to_string().as_bytes());
    tracing::info!(%peer, "punktfunk/1 client refused — it needs an update");
}

/// Everything a session needs from the plane that admitted it. One value, cloned per session,
/// because the browser plane admits differently (a device key, not a certificate) and then runs
/// exactly this session — and a second copy of the runner is the thing this must never become.
#[derive(Clone)]
pub(crate) struct SessionHost {
    pub(crate) opts: Arc<Punktfunk1Options>,
    pub(crate) audio_cap: AudioCapSlot,
    pub(crate) inj_tx: crate::inject::InputSender,
    pub(crate) mic_tx: std::sync::mpsc::SyncSender<crate::audio::MicFrame>,
    pub(crate) np: Arc<NativePairing>,
    /// Resolves each connect's profile before anything is built for it.
    pub(crate) profiles: Arc<crate::profiles::Profiles>,
    pub(crate) stats: Arc<StatsRecorder>,
    pub(crate) knobs: &'static HostKnobs,
    /// SHA-256 of this host's P-256 certificate: the host's name, which SPAKE2 and a key proof
    /// bind whichever certificate the client pins.
    pub(crate) host_fp: [u8; 32],
    /// SHA-256 of this host's ML-DSA-87 certificate: the pin a client holds once it rolled over.
    pub(crate) host_pq: [u8; 32],
    /// The host's VR; `None` with `PUNKTFUNK_VR` off, on a door and off Linux.
    pub(crate) vr: Option<Arc<stream::vr::VrHost>>,
    /// The management API's port, which each `Welcome` names; `0` on a host without one.
    pub(crate) mgmt_port: u16,
    /// The friend invites: the pairing gate lets in the devices approved through them, and
    /// placement finds the ones that came through one.
    pub(crate) invites: Option<Arc<crate::invites::Invites>>,
}

impl SessionHost {
    /// A host with nothing behind it: every channel's receiver is dropped. For tests of the
    /// admission code, which never reach the pipeline.
    #[cfg(test)]
    pub(crate) fn for_tests(
        np: Arc<NativePairing>,
        profiles: Arc<crate::profiles::Profiles>,
    ) -> SessionHost {
        SessionHost {
            opts: Arc::new(Punktfunk1Options {
                port: 0,
                source: Punktfunk1Source::Synthetic,
                seconds: 0,
                frames: 0,
                max_sessions: 0,
                max_concurrent: 1,
                require_pairing: true,
                allow_pairing: false,
                pairing_pin: None,
                paired_store: None,
                idle_timeout: None,
                mdns: false,
                ipv6: Ipv6::Off,
            }),
            audio_cap: Arc::new(std::sync::Mutex::new(None)),
            inj_tx: std::sync::mpsc::channel().0,
            mic_tx: std::sync::mpsc::sync_channel(1).0,
            np,
            profiles,
            stats: StatsRecorder::new(crate::stats_recorder::default_dir()),
            knobs: HostKnobs::get(),
            host_fp: [0; 32],
            host_pq: [0; 32],
            vr: None,
            mgmt_port: 0,
            invites: None,
        }
    }
}

/// Where video goes: the native endpoint's own socket, toward the connection's validated
/// address, or a browser's WebTransport datagrams. The stream thread turns either into the
/// `Box<dyn Transport>` that `Session` is written against.
pub(crate) enum DataPlane {
    Web(crate::webtransport::WebTransportPlane),
    Shared(Arc<link::V2Link>),
}

/// The session proper, after admission. Carrier-agnostic: the control stream is a [`link::CtlSend`]
/// / [`link::CtlRecv`] pair, datagrams go through [`link::SessionLink`], and video through
/// whatever [`DataPlane`] the caller built. The device is the link's
/// [`link::SessionLink::peer_fingerprint`], whichever plane admitted it. Past admission it runs
/// as phases over one [`SessionScope`]: negotiate, wire, planes, launch, stream.
pub(crate) async fn run_admitted(
    conn: link::SessionLink,
    send: link::CtlSend,
    recv: link::CtlReader,
    first: ClientHello,
    host: &SessionHost,
    data_plane: DataPlane,
    permit: tokio::sync::OwnedSemaphorePermit,
) -> Result<Served> {
    let (mut send, mut recv, mut first) = (send, recv, first);
    // The profile list offers a takeover to a paired device alone, so only its ask counts.
    let device = conn.peer_fingerprint().map(hex::encode);
    first.take_over &= device.is_some_and(|fp| host.np.listed(&fp));
    let admitted = admit_here(host, &conn, &mut send, &mut recv, &first, false).await?;
    let Some((mut who, resolved)) = admitted else {
        // Placed on its seat's host: the redirect was this connect's session.
        return Ok(Served::Session);
    };
    // Born before the handshake, so a Welcome-time display prep aborts if the client vanishes.
    let life = crate::lifecycle::Lifecycle::new();
    life.plays_while(access::device_access(
        (&host.np, &host.profiles),
        who.fp_hex.clone(),
        resolved.id.clone(),
        who.access_watch.is_some(),
    ));
    let mut scope = SessionScope::new(life, conn);
    // Held first, so the slot comes back last.
    scope.hold(permit);
    scope.hold(who.count.take());
    scope.hold(who.presence.take());
    #[cfg(target_os = "linux")]
    scope.hold(crate::hostsys::desk_lock::open(scope.life(), scope.conn(), &first).await?);
    spawn_end_watch(&scope);
    spawn_profile_watch(
        &scope,
        &host.profiles,
        resolved.id.clone(),
        who.fp_hex.clone(),
    );
    scope.life().enter(crate::lifecycle::Phase::Negotiating);
    let counters = who.counters.clone();
    // Every phase's error returns here, so every exit reaches the one teardown.
    let result: Result<()> = async {
        let agreed = negotiate_session(
            &mut scope,
            (&mut send, &mut recv),
            &first,
            host,
            &who,
            resolved,
        )
        .await?;
        let shared_plane = matches!(data_plane, DataPlane::Shared(_));
        let (wired, ends) = wire_session(
            &mut scope,
            (send, recv),
            host,
            &mut who,
            &agreed,
            shared_plane,
        )
        .await;
        planes::spawn_planes(&mut scope, host, &who, &agreed, &wired, ends)?;
        let outcome = &wired.launch_outcome_tx;
        let launch = launch::launch_session(&mut scope, &agreed, &wired.controls, outcome).await?;
        stream_session(&mut scope, host, who, agreed, wired, launch, data_plane).await
    }
    .await;
    // Before the teardown's own close, which a client without the feature gets alone: it would
    // show the reason as an error.
    if let Some(by) = counters.taken_by.get()
        && scope.life().reason() == Some(crate::events::SessionEndReason::Stolen)
        && (first.features).has(punktfunk_core::quic::v2::registry::FEATURE_TAKEN_OVER)
        && pf_paths::seat::role().follows_contract()
    {
        say_taken_over(scope.conn().clone(), &host.np, by.as_deref()).await;
    }
    scope.finish(&result).await;
    result.map(|()| Served::Session)
}

/// Closes a seat's session that device `by`, a fingerprint, took over, with that device's
/// pairing name.
async fn say_taken_over(conn: link::SessionLink, np: &NativePairing, by: Option<&str>) {
    use punktfunk_core::reject::RejectReason::TakenOver;
    let by = by.and_then(|fp| np.list().into_iter().find(|c| c.fingerprint == fp));
    let Some(device) = by.map(|c| c.name) else {
        return close_rejected(&conn, TakenOver).await;
    };
    let text = format!("{device} took over this profile.");
    let said = Said::new("close_taken_over_by", &text).param("device", device);
    conn.refuse_said(TakenOver.close_code(), &said).await;
}

/// What admission settled for one session. Every phase after it reads this.
struct Admitted {
    fp_hex: Option<String>,
    grants: u32,
    deadline_unix: Option<i64>,
    /// The trust record's watch, until the access task takes it.
    access_watch: Option<tokio::sync::watch::Receiver<crate::native_pairing::AccessState>>,
    expires_in_secs: u32,
    profile_ref: crate::events::ProfileRef,
    /// This device's session count, until the scope holds it.
    count: Option<crate::native_pairing::SessionCountGuard>,
    /// Its place on a locked profile's list, until the scope holds it.
    presence: Option<crate::profiles::locks::Presence>,
    knobs: SessionKnobs,
    /// Hello in hand; send thread finishes this when the first video packet leaves.
    bringup: Arc<crate::bringup::Trace>,
    /// Session totals for the summary. The input, audio and encode paths all outlive the
    /// guard that reads them, so they bump a shared block rather than hand a figure over.
    counters: Arc<crate::session_status::SessionCounters>,
    /// The host's ML-DSA-87 fingerprint when it now holds the device's offered pin
    /// ([`hold_offered_pin`]): the `ServerHello`'s answer.
    rollover: Option<[u8; 32]>,
}

/// The device's name and the pin `first` offers for it. Only a device that presented its name
/// as a certificate is heard, and only with the offered key's signature naming it. A browser's
/// key moves by its token.
fn proven_offer(conn: &link::SessionLink, first: &ClientHello) -> Option<([u8; 32], [u8; 32])> {
    let offer = first.rollover.as_ref().filter(|_| !conn.is_web())?;
    let name = conn.peer_fingerprint()?;
    let proven = punktfunk_core::tls::verify_device_rollover(&offer.cert, &offer.sig, &name)
        .is_ok_and(|pin| pin == offer.pin);
    (proven && conn.presented_fingerprint() == Some(name)).then_some((name, offer.pin))
}

/// The host's ML-DSA-87 fingerprint when it now holds the pin `first` offers for this device
/// ([`proven_offer`]): the answer `ServerHello`, `Redirect` or `Rollover` carries. Only a paired
/// device's offer is held. It holds one only while the host admits P-256, which
/// [`REFUSE_P256`](crate::native_pairing) ends: an app offers its pin on that certificate alone.
fn hold_offered_pin(
    np: &NativePairing,
    host_pq: &[u8; 32],
    conn: &link::SessionLink,
    first: &ClientHello,
) -> Option<[u8; 32]> {
    first.rollover.as_ref()?;
    let heard = proven_offer(conn, first).is_some_and(|(name, pin)| np.hold_pin(&name, &pin));
    if !heard {
        let device = conn.peer_fingerprint().map(hex::encode).unwrap_or_default();
        tracing::debug!(%device, "offered ML-DSA-87 pin not held");
    }
    heard.then_some(*host_pq)
}

/// The trust record, the profile and its placement, a person's own account unlocked first.
/// `None` once the profile was sent to play on its seat's host. `pad` places a pad session.
async fn admit_here(
    host: &SessionHost,
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    recv: &mut link::CtlReader,
    first: &ClientHello,
    pad: bool,
) -> Result<Option<(Admitted, crate::profiles::Resolved)>> {
    let fp_hex = conn.peer_fingerprint().map(hex::encode);
    // What the host spends between a paired device's hello and the session's negotiation.
    let admission = crate::bringup::Trace::start("admission", Arc::new(AtomicU32::new(0)));
    let Admission {
        grants,
        deadline_unix,
        watch,
        at_unix,
        session,
    } = admit(host, fp_hex.as_deref(), conn, first).await?;
    let rollover = hold_offered_pin(&host.np, &host.host_pq, conn, first);
    admission.mark("admitted");
    // Before anything is built for it: an unknown profile closes with no display touched.
    let resolved = match host
        .profiles
        .resolve(fp_hex.as_deref(), first.profile.as_deref())
    {
        Ok(r) => r,
        Err(e) => {
            use punktfunk_core::reject::RejectReason;
            let reason = match e {
                crate::profiles::ProfileError::Unknown
                | crate::profiles::ProfileError::NotThisSeat => RejectReason::ProfileUnknown,
                crate::profiles::ProfileError::SessionUnavailable => RejectReason::SeatUnavailable,
            };
            close_rejected(conn, reason).await;
            anyhow::bail!("profile refused: {e:?}");
        }
    };
    admission.mark("profile");
    tracing::info!(profile = %resolved.id, name = %resolved.display_name, via = ?resolved.via, "profile");
    // Before placement, so a profile that plays here and one sent to its seat pass one check.
    let fp = fp_hex.as_deref();
    let wire = (&mut *send, &mut *recv);
    let (presence, unlocked) = lock::admit(host, conn, wire, first, &resolved, fp).await?;
    admission.mark("unlocked");
    // A refusal ends the connect here and leaves the profile's last-used time alone.
    let placed = place_profile(
        conn,
        (send, recv),
        fp_hex.clone(),
        (first, rollover),
        (&resolved, unlocked),
        host,
        pad,
    )
    .await?;
    admission.finish("placed");
    host.profiles.touch(&resolved.id);
    if let Some(sent) = placed {
        // Every redirect record is held, so each one ends when its device leaves. A "this session"
        // grant and a friend invite last while their device plays, so the count is held too.
        if let (Some(fp), Some(sent)) = (fp_hex, sent) {
            let invites = host.invites.as_deref();
            let count = session.filter(|_| {
                host.np.is_session_only(&fp) || invites.is_some_and(|i| i.has_let_in(&fp))
            });
            hold_while_on_seat((count, presence), fp, sent, false);
        }
        return Ok(None);
    }
    let profile_ref = crate::events::ProfileRef {
        id: resolved.id.clone(),
        display_name: resolved.display_name.clone(),
    };
    let who = Admitted {
        fp_hex,
        grants,
        deadline_unix,
        access_watch: watch,
        expires_in_secs: remaining_secs_wire(deadline_unix, at_unix),
        profile_ref,
        count: session,
        presence,
        knobs: SessionKnobs::read(),
        bringup: crate::bringup::Trace::start("bringup", Arc::new(AtomicU32::new(0))),
        counters: Arc::new(crate::session_status::SessionCounters::default()),
        rollover,
    };
    Ok(Some((who, resolved)))
}

/// What the handshake settled, and what the session derives from it at once.
struct Agreed {
    n: handshake::Negotiated,
    /// `Copy` so the control task's `async move` and SessionContext both keep it.
    codec: crate::encode::Codec,
    gates: caps::ModeGates,
    told: caps::ToldCaps,
    format_change_ok: bool,
    /// The further screens the client asked for, when it speaks them.
    screens: Option<Vec<v2msg::Screen>>,
}

/// Whether device `fp`'s display slot follows its mode (`identity: per-client-mode`), so a
/// live resize would resolve a different slot.
fn slot_follows_the_mode(
    store: &crate::vdisplay::policy::DisplayPolicyStore,
    fp: Option<[u8; 32]>,
) -> bool {
    store.identity_for(fp.map(hex::encode).as_deref())
        == Some(crate::vdisplay::policy::Identity::PerClientMode)
}

/// The handshake under [`HANDSHAKE_TIMEOUT`], then [`Phase::BringUp`](crate::lifecycle::Phase).
async fn negotiate_session(
    scope: &mut SessionScope,
    (send, recv): (&mut link::CtlSend, &mut link::CtlReader),
    first: &ClientHello,
    host: &SessionHost,
    who: &Admitted,
    resolved: crate::profiles::Resolved,
) -> Result<Agreed> {
    let prep_done = scope.prep_done();
    let life = scope.life();
    let negotiation = handshake::Negotiation {
        conn: scope.conn(),
        first,
        source: host.opts.source,
        frames: host.opts.frames,
        bringup: &who.bringup,
        quit: life.quit_flag(),
        lease_quit: life.lease_quit(),
        stop: life.stop_flag(),
        prep_done,
        grants: who.grants,
        expires_in_secs: who.expires_in_secs,
        resolved,
        knobs: who.knobs,
        rollover: who.rollover,
        vr: host.vr.as_ref(),
        mgmt_port: host.mgmt_port,
    };
    let n = tokio::time::timeout(
        HANDSHAKE_TIMEOUT,
        handshake::negotiate(negotiation, send, recv),
    )
    .await
    .map_err(|_| anyhow!("handshake timed out after {HANDSHAKE_TIMEOUT:?}"))??;
    life.enter(crate::lifecycle::Phase::BringUp);
    tracing::info!(
        client_kind = n.client_link.kind,
        client_mbps = n.client_link.mbps,
        host_kind = n.host_link.iface_kind,
        host_mbps = n.host_link.link_mbps,
        "link facts of both ends"
    );
    // Read here and kept: a console change mid-session must not change this session's answer. A
    // `join` session is asked at each switch, by its display's hold.
    let tenure = n.terms.tenure;
    let gates = caps::ModeGates {
        per_client_mode: slot_follows_the_mode(
            crate::vdisplay::policy::prefs(),
            scope.conn().peer_fingerprint(),
        ),
        mirrors: tenure.mirrors(),
        vr: n.vr.is_some(),
    };
    // A VR session's format is the driver's pool: every ask to change it is refused.
    let format_change_ok = tenure.may_change_format() && n.vr.is_none();
    let told = caps::ToldCaps::new(
        punktfunk_core::quic::SessionCaps {
            compositor: n.welcome.compositor,
            host_caps: n.welcome.host_caps,
            host_caps2: n.welcome.host_caps2,
            features: n.features,
        },
        first.features,
    );
    let codec = n.terms.codec;
    tracing::info!(
        peer = %scope.conn().remote_address(),
        mode = ?n.terms.hello.mode,
        compositor = n.terms.compositor.map(|c| c.id()).unwrap_or("none"),
        gamepad = n.welcome.gamepad.as_str(),
        // Build + the shell that dialled, so two sessions from one device are told apart here.
        // "-" is a client too old to send one.
        client = n.client_label.as_deref().unwrap_or("-"),
        "handshake complete — streaming"
    );
    let screens = n
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_SCREENS)
        .then(|| first.screens.clone());
    Ok(Agreed {
        n,
        codec,
        gates,
        told,
        format_change_ok,
        screens,
    })
}

/// What the launch and the stream take of the session's lanes.
struct Wired {
    stream_ends: wiring::StreamEnds,
    shared: wiring::SessionShared,
    controls: crate::session_status::SessionControls,
    launch_outcome_tx: crate::gamelease::OutcomeTx,
    /// Filled by the stream thread's encoder open; the input thread reads it.
    frame_map: input::FrameMap,
    /// Filled by the stream thread once it has a gamescope; the clipboard reads it.
    #[cfg(target_os = "linux")]
    gamescope_xwayland: pf_clipboard::GamescopeXwayland,
    client_name: Option<String>,
    /// Stream loop parks the seat pointer through the same path client input takes.
    #[cfg(target_os = "linux")]
    input_tx: std::sync::mpsc::SyncSender<ClientInput>,
}

/// The session's lanes, the path-MTU watch, the clipboard, the control task and the access
/// watch. The lanes' other ends go to the planes and the stream.
async fn wire_session(
    scope: &mut SessionScope,
    (ctrl_send, ctrl_recv): (link::CtlSend, link::CtlReader),
    host: &SessionHost,
    who: &mut Admitted,
    agreed: &Agreed,
    // The native endpoint's own socket carries the video, not a browser's datagrams.
    shared_plane: bool,
) -> (Wired, PlaneEnds) {
    let (conn, n) = (scope.conn(), &agreed.n);
    // Handshake stream stays open: Reconfigure → data plane rebuilds capture/encoder;
    // ProbeRequest → FLAG_PROBE burst. Inbound and outbound multiplexed with `select!`.
    let SessionWiring {
        control: control_ends,
        stream: stream_ends,
        shard,
        mut shared,
    } = SessionWiring::new(
        &n.welcome,
        agreed.told.sinks(),
        &n.terms.tenure,
        host.opts.source,
        crate::send_pacing::Ports::of(
            (n.host_link.iface_kind, n.host_link.link_mbps),
            (n.client_link.kind, n.client_link.mbps),
        ),
    );
    shared.decided = n.terms.host_decides.then(Arc::default);
    if !n.probe_only {
        let device = (who.fp_hex.as_deref(), conn.path_ip());
        shared.record = begin_record(n, device, shared.decided.clone());
    }
    #[cfg(test)]
    tests::wired(&stream_ends.caps, &shared, &n.terms);
    // Shard renegotiation only if `Hello::max_shard_payload` and not PyroWave (PyroWave pins
    // the Welcome value for the session; a mid-stream re-key would desync). Not for a browser
    // either: the driver's targets are UDP-over-IP maths, and a WebTransport datagram also
    // carries QUIC and HTTP/3 framing, so a grow it computed would not fit.
    let shard_reneg = (n.terms.hello.max_shard_payload > 0
        && agreed.codec != crate::encode::Codec::PyroWave
        && shared_plane)
        .then_some(wire_mtu::ShardReneg {
            change_tx: shard.change_tx,
            ack_rx: shard.ack_rx,
            apply_tx: shard.apply_tx,
        });
    // Path-MTU watch for the connection's life: clamp for the next session, and heal/grow
    // this one if the driver exists, including after the client moves.
    wire_mtu::spawn_watch(
        conn.clone(),
        n.welcome.shard_payload as usize,
        n.terms.hello.max_shard_payload,
        shard_reneg,
    );
    let gamescope_xwayland = pf_clipboard::GamescopeXwayland::default();
    let Lanes {
        access: (access_tx, access_rx),
        audio_rx,
        pad_rx,
        launch_outcome: (launch_outcome_tx, launch_outcome_rx),
        feedback_rx,
        audio_config_rx,
        controls,
        planes,
    } = session_lanes(host, who, n);
    // Control task flips on `ClipControl`; lifecycle clears it if CLIPBOARD is revoked.
    let clip_enabled = Arc::new(AtomicBool::new(false));
    let clip = start_clipboard(
        conn,
        controls.grants.clone(),
        clip_enabled.clone(),
        clip_target(n.terms.compositor, &gamescope_xwayland),
        video_room(&shared, who.counters.clone()),
    )
    .await;
    let to_control = ToControl {
        ctrl_send,
        ctrl_recv,
        ends: control_ends,
        shared: shared.clone(),
        input_tx: planes.input.0.clone(),
        feedback_rx,
        feedback_tx: planes.feedback_tx.downgrade(),
        clip_enabled: clip_enabled.clone(),
        clip,
        gamescope_xwayland: gamescope_xwayland.clone(),
        session_grants: controls.grants.clone(),
        access_rx,
        audio_rx,
        audio_config_rx,
        pad_rx,
        launch_outcome_rx,
    };
    spawn_control(scope, host, who, agreed, to_control);
    let client_name = client_name(&host.np, who.fp_hex.as_deref(), &n.terms.hello);
    watch_access(
        scope,
        who,
        &controls,
        &clip_enabled,
        access_tx,
        &client_name,
    );
    let wired = Wired {
        stream_ends,
        shared,
        controls,
        launch_outcome_tx,
        frame_map: input::FrameMap::default(),
        #[cfg(target_os = "linux")]
        gamescope_xwayland,
        client_name,
        #[cfg(target_os = "linux")]
        input_tx: planes.input.0.clone(),
    };
    (wired, planes)
}

/// The record of a session of the device with fingerprint `fp_hex` at `address`, in a folder named
/// by the fingerprint's first twelve digits, as the log names the device. The host's rule decides
/// the rate of one with a `decided`.
fn begin_record(
    n: &handshake::Negotiated,
    (fp_hex, address): (Option<&str>, std::net::IpAddr),
    decided: Option<Arc<abr::Decided>>,
) -> Option<abr::Recorder> {
    use punktfunk_core::abr::record::{AskedBy, Config, Control};
    let (mode, fixed) = (n.welcome.mode, !n.terms.bitrate_auto());
    let format = punktfunk_core::quic::VideoFormat::of_welcome(&n.welcome);
    let bounds_kbps = n
        .terms
        .pyrowave_bounds_kbps(&n.terms.intent.picture(), format);
    let config = Config {
        width: mode.width as u16,
        height: mode.height as u16,
        refresh_mhz: mode.millihz(),
        codec: n.terms.codec.as_str().to_owned(),
        encoder: String::new(),
        client_os: n.client_os.clone(),
        client_link: n.client_link,
        host_link: punktfunk_core::quic::LinkFacts {
            kind: n.host_link.iface_kind,
            mbps: n.host_link.link_mbps,
        },
        stamp_error_us: n.stamp_error_us,
        control: match (fixed, &decided) {
            (true, _) => Control::Fixed,
            (false, Some(_)) => Control::HostDecides,
            (false, None) => Control::ClientAsks,
        },
        path: None,
        upper_kbps: bounds_kbps.map_or_else(|| abr::upper_kbps(mode, format), |b| Some(b.1)),
        opening_kbps: Some(n.welcome.bitrate_kbps),
        lower_kbps: bounds_kbps.map(|b| b.0),
    };
    let by = if fixed { AskedBy::Fixed } else { AskedBy::Host };
    let device = fp_hex.and_then(|fp| fp.get(..12)).unwrap_or("unpaired");
    let opening = (n.welcome.bitrate_kbps, by);
    abr::Recorder::begin((device, address), config, opening, decided)
}

/// The session's lanes beside [`SessionWiring`]'s, both ends, and the controls its management
/// routes act on.
struct Lanes {
    access: (
        tokio::sync::mpsc::UnboundedSender<AccessUpdate>,
        tokio::sync::mpsc::UnboundedReceiver<AccessUpdate>,
    ),
    audio_rx: tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::AudioState>,
    pad_rx: tokio::sync::mpsc::UnboundedReceiver<input::PadToClient>,
    launch_outcome: (
        crate::gamelease::OutcomeTx,
        tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::LaunchOutcome>,
    ),
    feedback_rx: tokio::sync::mpsc::Receiver<punktfunk_core::quic::v2::dgram::Feedback>,
    audio_config_rx:
        tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::v2::msg::AudioConfig>,
    controls: crate::session_status::SessionControls,
    planes: PlaneEnds,
}

/// One bounded channel for pointer/keyboard and rich input, fed by the datagram loop and by the
/// control loop's key edges. Unbounded is RSS DoS: the producer outruns the consumer; pen
/// batches amplify. Drop is correct: stale input is already worthless; the injector re-syncs
/// from the next event.
const INPUT_QUEUE_DEPTH: usize = 1024;

/// What `DELETE /session/{id}` and its siblings act on, and whose pads the session's are: the
/// device's stored player pick, keyed by the pairing fingerprint and never by an address, so
/// the same device reconnecting is the same player. `ceiling` is the pairing's own mask: a
/// live re-point clamps to it, so the console never grants past the pairing.
fn session_controls(
    host: &SessionHost,
    who: &Admitted,
    preset: Option<crate::events::PresetRef>,
    access_tx: tokio::sync::mpsc::UnboundedSender<AccessUpdate>,
    audio_tx: Option<tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::AudioState>>,
) -> (
    crate::session_status::SessionControls,
    crate::inject::pad_pool::PadIdentity,
) {
    let fp_hex = who.fp_hex.as_deref();
    let preferred_pad_slot = fp_hex.and_then(|fp| host.np.pad_slot_of(fp));
    let pad_id = crate::inject::pad_pool::PadIdentity::new(fp_hex, preferred_pad_slot);
    let controls = crate::session_status::SessionControls {
        // One relaxed load per event. Written by `access_lifecycle` and by the console's
        // re-point (`SessionControls::set_grants`).
        grants: Arc::new(AtomicU32::new(who.grants)),
        ceiling: Arc::new(AtomicU32::new(who.grants)),
        muted: Arc::new(AtomicBool::new(false)),
        deadline_unix: Arc::new(std::sync::atomic::AtomicI64::new(
            who.deadline_unix.unwrap_or(0),
        )),
        access_tx: Some(access_tx),
        audio_tx,
        pad_slots: Arc::new(std::sync::atomic::AtomicU16::new(0)),
        fingerprint: who.fp_hex.clone(),
        preset,
        profile: Some(who.profile_ref.clone()),
        pad_owner: pad_id.owner,
        preferred_pad_slot: Arc::new(std::sync::atomic::AtomicU8::new(
            preferred_pad_slot.unwrap_or(crate::session_status::NO_PAD_SLOT),
        )),
        shared_pad_slot: Arc::new(std::sync::atomic::AtomicU8::new(
            crate::session_status::NO_PAD_SLOT,
        )),
        // Written by the input thread, read by `GET /session/{id}/pads`.
        pads: Arc::new(crate::pad_feed::PadFeed::new()),
    };
    (controls, pad_id)
}

fn session_lanes(host: &SessionHost, who: &Admitted, n: &handshake::Negotiated) -> Lanes {
    // Lifecycle and the per-session management routes → control task. Both lanes stay
    // open for the whole session: the console can re-point or mute an anonymous client too.
    let (access_tx, access_rx) = tokio::sync::mpsc::unbounded_channel::<AccessUpdate>();
    let (audio_tx, audio_rx) =
        tokio::sync::mpsc::unbounded_channel::<punktfunk_core::quic::AudioState>();
    // Input thread → client: which player each of this session's pads is.
    let (pad_tx, pad_rx) = tokio::sync::mpsc::unbounded_channel::<input::PadToClient>();
    let pad_writes = n
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_PAD_WRITES);
    // Launch verdict lane. Unbounded and opened here so the launch's library resolve can
    // refuse onto it before the stream thread exists.
    let launch_outcome = tokio::sync::mpsc::unbounded_channel();
    let (controls, pad_id) = session_controls(
        host,
        who,
        n.preset.clone(),
        access_tx.clone(),
        Some(audio_tx),
    );
    let input = input::queue(INPUT_QUEUE_DEPTH);
    // The client's feedback datagrams, datagram reader → control task. Bounded: the peer sets
    // the rate, and each datagram repeats the last closed window, so a full lane drops.
    const FEEDBACK_DEPTH: usize = 64;
    let (feedback_tx, feedback_rx) = tokio::sync::mpsc::channel(FEEDBACK_DEPTH);
    // The audio thread's `AudioConfig`s, onto the control stream. Only a client that reopens
    // its player gets one.
    let (audio_config_tx, audio_config_rx) = tokio::sync::mpsc::unbounded_channel();
    let audio_epochs = n
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_AUDIO_EPOCH)
        .then_some(audio_config_tx);
    Lanes {
        access: (access_tx, access_rx),
        audio_rx,
        pad_rx,
        launch_outcome,
        feedback_rx,
        audio_config_rx,
        controls,
        planes: PlaneEnds {
            input,
            pad_id,
            pad_tx,
            pad_writes,
            feedback_tx,
            audio_epochs,
        },
    }
}

/// The control task's ends of the session's lanes, named as [`control::Task`] names them.
struct ToControl {
    ctrl_send: link::CtlSend,
    ctrl_recv: link::CtlReader,
    ends: wiring::ControlEnds,
    shared: wiring::SessionShared,
    input_tx: std::sync::mpsc::SyncSender<ClientInput>,
    feedback_rx: tokio::sync::mpsc::Receiver<punktfunk_core::quic::v2::dgram::Feedback>,
    feedback_tx: tokio::sync::mpsc::WeakSender<punktfunk_core::quic::v2::dgram::Feedback>,
    clip_enabled: Arc<AtomicBool>,
    clip: pf_clipboard::ClipCoord,
    gamescope_xwayland: pf_clipboard::GamescopeXwayland,
    session_grants: Arc<AtomicU32>,
    access_rx: tokio::sync::mpsc::UnboundedReceiver<AccessUpdate>,
    audio_rx: tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::AudioState>,
    audio_config_rx:
        tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::v2::msg::AudioConfig>,
    pad_rx: tokio::sync::mpsc::UnboundedReceiver<input::PadToClient>,
    launch_outcome_rx: tokio::sync::mpsc::UnboundedReceiver<punktfunk_core::quic::LaunchOutcome>,
}

/// The control task, over the handshake's control stream.
fn spawn_control(
    scope: &SessionScope,
    host: &SessionHost,
    who: &Admitted,
    agreed: &Agreed,
    to: ToControl,
) {
    let conn = scope.conn();
    let (n, codec, source, knobs) = (&agreed.n, agreed.codec, host.opts.source, who.knobs);
    let (terms, welcome, host_link, features) = (&n.terms, &n.welcome, &n.host_link, &n.features);
    let hello = &terms.hello;
    let ToControl {
        ctrl_send,
        ctrl_recv,
        ends,
        shared,
        input_tx,
        feedback_rx,
        feedback_tx,
        clip_enabled,
        clip,
        gamescope_xwayland,
        session_grants,
        access_rx,
        audio_rx,
        audio_config_rx,
        pad_rx,
        launch_outcome_rx,
    } = to;
    // Only sources that can keep encoder and packetizer FEC in one wire budget adapt it.
    // Synthetic-abr derives frame bytes from FEC every frame; the virtual path publishes
    // a proposal only after its encoder accepts the matching rate. Fixed synthetic and
    // the standalone software source have no coordinated retarget path.
    let adaptive_fec = adaptive_fec_for(source, knobs.fec_pct.is_some());
    scope.task(control::run(control::Task {
        ctrl_send,
        ctrl_recv,
        terms: terms.clone(),
        clock: conn.v2_session().clock.clone(),
        input_tx,
        stream_config: v2msg::StreamConfig {
            stream: 0,
            epoch: 0,
            mode: welcome.mode,
            codec: welcome.codec,
            bit_depth: welcome.bit_depth,
            color: [
                welcome.color.primaries,
                welcome.color.transfer,
                welcome.color.matrix,
                welcome.color.full_range,
            ],
            chroma_format: welcome.chroma_format,
            host_iface_kind: host_link.iface_kind,
            host_link_mbps: host_link.link_mbps,
            host_sndbuf_kb: host_link.sndbuf_kb,
            host_forced_shape: host_link.forced_shape,
            picture: terms.intent.picture().wire(welcome.mode),
        },
        anchored: features.has(punktfunk_core::quic::v2::registry::FEATURE_STREAM_CONFIG),
        codec,
        gates: agreed.gates,
        told: agreed.told,
        client_codecs: punktfunk_core::quic::advertised(hello.video_codecs),
        preferred_codec: hello.preferred_codec,
        // The synthetic source encodes test frames under any codec it is told; the others switch
        // within what the session's source and resolution emit.
        host_codecs: if source == Punktfunk1Source::Synthetic {
            punktfunk_core::quic::CODEC_H264
                | punktfunk_core::quic::CODEC_HEVC
                | punktfunk_core::quic::CODEC_AV1
        } else {
            handshake::offered_codecs(
                source,
                n.probe_only,
                n.vr.is_some(),
                terms.encoder.wire_caps(),
            )
        },
        format_change_ok: agreed.format_change_ok
            && features.has(punktfunk_core::quic::v2::registry::FEATURE_FORMAT_EPOCH),
        adaptive_fec,
        pyrowave_automatic: terms.bitrate_auto() && codec == crate::encode::Codec::PyroWave,
        wire_bytes: u64::from(welcome.shard_payload)
            + punktfunk_core::abr::budget::SHARD_WIRE_OVERHEAD,
        ack_reason: n.abr_features & punktfunk_core::quic::EXT_ABR_ACK_REASON != 0,
        feedback_rx,
        feedback_tx,
        probe_only: n.probe_only,
        ends,
        shared,
        clip_enabled,
        clip,
        gamescope_xwayland,
        session_grants,
        access_rx,
        audio_rx,
        audio_config_rx,
        pad_rx,
        launch_outcome_rx,
        load: features
            .has(punktfunk_core::quic::v2::registry::FEATURE_HOST_LOAD)
            .then(crate::telemetry::host_load::subscribe),
        takes_pause: features.has(punktfunk_core::quic::v2::registry::FEATURE_VIDEO_PAUSE),
        peer: conn.remote_address().ip(),
        plane: conn.plane(),
        counters: who.counters.clone(),
        stats: host.stats.clone(),
        conn: conn.clone(),
    }));
}

/// The access task: the expiry clock and the trust record's watch. Only a fingerprint has a
/// record to watch; with no record there is nothing to expire.
fn watch_access(
    scope: &SessionScope,
    who: &mut Admitted,
    controls: &crate::session_status::SessionControls,
    clip_enabled: &Arc<AtomicBool>,
    access_tx: tokio::sync::mpsc::UnboundedSender<AccessUpdate>,
    client_name: &Option<String>,
) {
    match (who.fp_hex.clone(), who.access_watch.take()) {
        (Some(fp_hex), Some(watch_rx)) => {
            let device = crate::events::DeviceRef {
                name: client_name
                    .clone()
                    .unwrap_or_else(|| crate::native_pairing::sanitize_device_name("", &fp_hex)),
                fingerprint: fp_hex,
                plane: crate::events::Plane::Native,
            };
            scope.task(access_lifecycle(
                scope.conn().clone(),
                watch_rx,
                controls.clone(),
                clip_enabled.clone(),
                access_tx,
                device,
                scope.life().clone(),
            ));
        }
        _ => drop(access_tx),
    }
}

/// The data plane bound, then the source on its stream thread until it returns, or until
/// [`STREAM_STOP_GRACE`] after `stop`, then the [`drain`].
async fn stream_session(
    scope: &mut SessionScope,
    host: &SessionHost,
    who: Admitted,
    agreed: Agreed,
    wired: Wired,
    launch: SessionLaunch,
    data_plane: DataPlane,
) -> Result<()> {
    let (conn, codec) = (scope.conn().clone(), agreed.codec);
    let Agreed { mut n, screens, .. } = agreed;
    let Wired {
        stream_ends,
        shared,
        controls,
        launch_outcome_tx,
        frame_map,
        #[cfg(target_os = "linux")]
        gamescope_xwayland,
        client_name,
        #[cfg(target_os = "linux")]
        input_tx,
    } = wired;
    let (hello, welcome) = (&n.terms.hello, &n.welcome);
    let pads_of = (controls.pads.clone(), controls.fingerprint.clone());
    let clear = n
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_CLEAR_PLACEMENT);
    let (transport, wire_sock, media) = bind_data_plane(
        data_plane,
        &who.bringup,
        clear,
        shared.offload_switch.clone(),
    )?;
    #[cfg(test)]
    let transport = tests::over_the_link(transport);
    let session = Session::new(welcome.session_config(Role::Host), media, transport)
        .map_err(|e| anyhow!("host session: {e:?}"))?;
    let common = StreamCommon {
        session,
        intent: n.terms.intent,
        seconds: host.opts.seconds,
        life: scope.life().clone(),
        counters: who.counters,
        ends: stream_ends,
        shared,
        bitrate_kbps: welcome.bitrate_kbps,
        audio_reserved_kbps: audio_reserved_kbps(welcome),
        shard_payload: welcome.shard_payload,
        // 0xCF host-timing only if the client advertised the cap.
        timing_conn: (hello.video_caps & punktfunk_core::quic::VIDEO_CAP_HOST_TIMING != 0)
            .then(|| conn.clone()),
        // Client reassembles probe filler in its own index window. Clear → decline probes.
        probe_seq: hello.video_caps & punktfunk_core::quic::VIDEO_CAP_PROBE_SEQ != 0,
        stats: host.stats.clone(),
        client_label: launch.client().to_owned(),
        bringup: who.bringup,
        wire_sock,
        codec,
        controls,
        client_name,
        // From Welcome colour, not from depth: a 10-bit SDR session is 10 + SDR.
        hdr: welcome.color.is_hdr(),
        bit_depth: welcome.bit_depth,
        color: welcome.color,
        // `Yuv444` only when the handshake gate passed.
        chroma: if welcome.chroma_format == punktfunk_core::quic::CHROMA_IDC_444 {
            crate::encode::ChromaFormat::Yuv444
        } else {
            crate::encode::ChromaFormat::Yuv420
        },
    };
    // Explicit-rate PyroWave: the client's ramp closes with one lower pin. No ramp where the host
    // decides.
    let fit_pin =
        hello.bitrate_kbps != 0 && !n.terms.host_decides && codec == crate::encode::Codec::PyroWave;
    // A VR session streams the driver's frames, whatever the host's own source.
    let source = match n.vr {
        Some(_) => Punktfunk1Source::Virtual,
        None => host.opts.source,
    };
    let (frames, probe_only, prep) = (host.opts.frames, n.probe_only, n.prep.take());
    let display = display_half(
        scope,
        host,
        who.knobs,
        n,
        screens,
        DisplayLanes {
            launch_outcome: launch_outcome_tx,
            frame_map,
            #[cfg(target_os = "linux")]
            gamescope_xwayland,
            #[cfg(target_os = "linux")]
            input_tx,
        },
        launch,
    );
    // Client address: what the registry groups sessions of one NAT or tunnel by.
    let (plane, peer) = (conn.plane(), conn.remote_address().ip());
    // Its own thread, not a pool thread: no async on the hot path, and what it spawns (the
    // encoder's and the driver's threads) inherits its raise, which a pool thread's children
    // never do. It keeps the runtime's context for the calls that need one.
    let rt = tokio::runtime::Handle::current();
    let (done_tx, done) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("punktfunk1-stream".into())
        .spawn(move || {
            let _rt = rt.enter();
            let _ = done_tx.send(run_source(
                common, source, frames, probe_only, fit_pin, plane, peer, display, prep,
            ));
        })
        .context("spawn stream thread")?;
    // `stop` is advisory: a stuck syscall inside an iteration never sees it, and teardown
    // waits on this join. Bound the wait: after `STREAM_STOP_GRACE`, abandon the thread
    // (cannot cancel a blocking thread) so the slot and admission entry come back.
    let joined = tokio::select! {
        joined = done => joined.context("stream thread"),
        () = stop_overdue(scope.life().stop_flag()) => {
            tracing::error!(
                grace_s = STREAM_STOP_GRACE.as_secs(),
                "stream thread wedged after stop: abandoned to free the session slot, its capture \
                 and encoder held until the stuck call returns — report this with the log above"
            );
            Err(anyhow!("stream thread wedged after stop"))
        }
    };
    // The device's pads, for its next emulator launch ([`crate::emulators::remember_pads`]).
    if let (feed, Some(device)) = pads_of {
        tokio::task::spawn_blocking(move || crate::emulators::remember_pads(&device, &feed.seen()));
    }
    joined??;
    drain(scope.life().stop_flag(), || conn.close_reason().is_some()).await;
    Ok(())
}

/// Longest a session that ended keeps its connection open for its last control bytes to leave.
const DRAIN: std::time::Duration = std::time::Duration::from_secs(1);

/// Waits out [`DRAIN`] until nothing more can leave: `closed` says the connection is gone, or
/// this client's own reconnect superseded the session
/// ([`supersede`](crate::vdisplay::admission::supersede)). A stolen session drains in full: its
/// client is still there.
async fn drain(stop: &Arc<AtomicBool>, closed: impl Fn() -> bool) {
    let deadline = tokio::time::Instant::now() + DRAIN;
    while !closed()
        && !crate::vdisplay::admission::superseded(stop)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

/// What the display half takes of the session's lanes.
struct DisplayLanes {
    launch_outcome: crate::gamelease::OutcomeTx,
    frame_map: input::FrameMap,
    #[cfg(target_os = "linux")]
    gamescope_xwayland: pf_clipboard::GamescopeXwayland,
    #[cfg(target_os = "linux")]
    input_tx: std::sync::mpsc::SyncSender<ClientInput>,
}

/// The virtual source's display half. The stream thread owns it for every source, so the
/// launch claim and the input sender drop with the thread, before teardown joins input.
fn display_half(
    scope: &SessionScope,
    host: &SessionHost,
    knobs: SessionKnobs,
    n: handshake::Negotiated,
    screens: Option<Vec<v2msg::Screen>>,
    lanes: DisplayLanes,
    launch: SessionLaunch,
) -> impl FnOnce(StreamCommon) -> SessionContext + use<> {
    let conn = scope.conn().clone();
    // Re-points input across compositor switches and hands identity to backends.
    #[cfg(target_os = "linux")]
    let (isolation, input_route, inj_session_tx, follows_seat) = (
        scope.planes().isolation.clone(),
        scope.planes().input_route.clone(),
        scope.planes().inj_session_tx.clone(),
        plays_seat_mode(),
    );
    #[cfg(target_os = "linux")]
    let inj_tx = host.inj_tx.clone();
    let host_knobs = host.knobs;
    let handshake::Negotiated {
        terms,
        welcome,
        features,
        vr,
        ..
    } = n;
    // Read back from what the ServerHello agreed.
    let mut format_facts = handshake::FormatFacts::of(
        &terms.hello,
        crate::session_plan::StudioAsk::of(&features),
        terms.compositor,
        terms.gamescope_route.as_ref(),
        &knobs,
        terms.joined.as_ref(),
        handshake::follows_source(&features, &terms.tenure),
        terms.mirrored(),
    );
    format_facts.kept_hdr = terms.kept_hdr;
    // The content the Welcome was resolved for, not a second look at it.
    format_facts.content_hdr = format_facts
        .follows_content()
        .then_some(welcome.color.is_hdr());
    if vr.is_some() {
        format_facts = format_facts.of_vr();
    }
    // Mid-stream resize counterpart; latest accepted Reconfigure wins.
    let resize_ms: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
    move |common| SessionContext {
        common,
        terms,
        format_facts,
        host_knobs,
        knobs,
        conn,
        launch,
        launch_outcome: lanes.launch_outcome,
        frame_map: lanes.frame_map,
        #[cfg(target_os = "linux")]
        gamescope_xwayland: lanes.gamescope_xwayland,
        resize_ms,
        #[cfg(target_os = "linux")]
        input_tx: lanes.input_tx,
        #[cfg(target_os = "linux")]
        isolation,
        #[cfg(target_os = "linux")]
        input_route,
        #[cfg(target_os = "linux")]
        inj_shared_tx: inj_tx,
        #[cfg(target_os = "linux")]
        inj_session_tx,
        #[cfg(target_os = "linux")]
        follows_seat,
        screens,
        vr,
    }
}

/// A seat profile plays on its seat's host: send the client there, or say why not. A person's
/// own Linux account goes there only once the supervisor unlocked it for this device, and the
/// device's claim on it goes to [`unlock::watch_left`]. A made seat starts for a dial that
/// announced an unlock ([`start_for_dial`]) when `unlocked` (that unlock opened the profile's
/// lock) or when a wake would start it for this device ([`crate::seats::wake::may_wake`]). A
/// device that may start the seat has a silent host of it restarted ([`restart_for_dial`]). A
/// browser waits for its seat's browser plane ([`await_browser_plane`]), and a relayed one is
/// refused at a person's own Linux account. A device that came through a friend invite waits for
/// its seat's host to open a path to it ([`path_ask`]). A `pad` session starts no seat. Another
/// device's stream there ends only here at the last step, once the profile is open to this one.
/// `Some` when the session ended in a redirect, with the redirect record made once the redirect
/// left (none for a device with no fingerprint); `None` when it plays here.
pub(crate) async fn place_profile(
    conn: &link::SessionLink,
    (send, recv): (&mut link::CtlSend, &mut link::CtlReader),
    fp: Option<String>,
    (first, rollover): (&ClientHello, Option<[u8; 32]>),
    (resolved, unlocked): (&crate::profiles::Resolved, bool),
    host: &SessionHost,
    pad: bool,
) -> Result<Option<Option<crate::seats::sent::Sent>>> {
    use crate::seats::placement::{here, place, place_taking_over, Asker, Placement};
    if here(&resolved.os_account) {
        unlock::refuse_relayed_browser_here(conn).await?;
        return Ok(None);
    }
    let seats = unlock::seats_for(fp.as_deref());
    let asked = Arc::clone(&seats);
    let mut snap = tokio::task::spawn_blocking(move || asked.ledger())
        .await
        .context("seat ledger task")?;
    let mut seat_started = false;
    let claim = match snap.person_row(&resolved.os_account).cloned() {
        Some(row) => {
            let device = fp.as_deref().map(|fp| {
                let label = host
                    .np
                    .list()
                    .into_iter()
                    .find(|c| c.fingerprint.eq_ignore_ascii_case(fp))
                    .map(|c| c.name);
                unlock::device(fp, label.as_deref())
            });
            let (seat, claim, started) =
                unlock::unlock(conn, send, recv, first, &row, device, &seats).await?;
            seat_started = started;
            if let Some(at) = snap.seats.iter().position(|s| s.id == seat.id) {
                snap.seats[at] = seat;
            }
            Some(claim)
        }
        None => None,
    };
    let pq = conn.on_mldsa87();
    let may_start = claim.is_none()
        && !pad
        && (unlocked
            || crate::seats::wake::may_wake(
                Some(&host.np),
                &host.profiles,
                &resolved.id,
                fp.as_deref(),
            ));
    let to_open = path_ask(
        host,
        conn.is_web(),
        conn.presented_fingerprint(),
        conn.remote_address(),
    );
    let by_invite = to_open.is_some();
    // A dial with an announced unlock starts its stopped seat when that unlock opened the
    // lock, or as a wake would. So does an invited device's, which can send no wake: it reaches
    // the host on the stream's port alone.
    if may_start && (first.unlock_follows() || by_invite) {
        let (next, started) =
            start_for_dial(conn, send, &seats, snap, &resolved.os_account, pq).await?;
        snap = next;
        seat_started |= started;
    }
    let follows = first
        .features
        .has(punktfunk_core::quic::v2::registry::FEATURE_PROFILES);
    let browser = conn.is_web();
    let running = snap
        .row_of(&resolved.os_account)
        .and_then(|id| snap.seat(id))
        .filter(|(s, _)| s.runtime.state == pf_seats::RuntimeState::Running);
    // Before placement, which would send the device to a host that doesn't answer. The Windows
    // supervisor starts nothing for a seat that runs.
    if let Some((seat, _)) = running
        && may_start
        && !seat_started
        && !cfg!(windows)
    {
        seat_started = restart_for_dial(conn, send, &seats, seat).await?;
    }
    let wait = if seat_started {
        STARTED_PLANE_WAIT
    } else {
        RUNNING_PLANE_WAIT
    };
    // Before `place`, which holds the seat for the device it redirects.
    let answered = match (running, to_open) {
        (Some((seat, _)), _) if browser => await_browser_plane(conn, send, seat.clone(), wait)
            .await
            .map(|plane| (plane, None)),
        (Some((seat, _)), Some(of)) => await_path(conn, send, seat.clone(), wait, of)
            .await
            .map(|path| (None, path)),
        _ => Ok((None, None)),
    };
    let (plane, path) = match answered {
        Ok(answered) => answered,
        Err(e) => {
            if let Some(claim) = claim {
                unlock::watch_left(seats, claim, false);
            }
            return Err(e);
        }
    };
    let asked = first.take_over;
    let who = resolved.clone();
    // The row `place` redirects to, and the device it redirects.
    let row = snap.row_of(&resolved.os_account).map(str::to_owned);
    let device = fp.clone();
    let placed = tokio::task::spawn_blocking(move || {
        let second = crate::vdisplay::policy::prefs().seat_rule(fp.as_deref(), asked);
        let asker = Asker {
            fp: fp.as_deref(),
            follows_redirects: follows,
            second,
            browser,
            pq,
            by_invite,
            pad,
        };
        if second == crate::vdisplay::policy::ModeConflict::Steal {
            place_taking_over(&who, &asker, &snap, plane, path)
        } else {
            place(&who, &asker, &snap, plane, path)
        }
    })
    .await
    .context("placement task")?;
    match placed {
        Placement::Redirect(mut to) => {
            to.rollover = rollover.map(hex::encode).unwrap_or_default();
            tracing::info!(profile = %resolved.id, seat = %to.seat_name, port = to.port,
                "redirected to the profile's seat");
            let sent = redirect(conn, send, &to).await;
            if let Some(claim) = claim {
                unlock::watch_left(seats, claim, sent.is_ok());
            }
            sent?;
            let record = device
                .zip(row)
                .map(|(fp, row)| crate::seats::sent::record(&fp, &row));
            Ok(Some(record))
        }
        Placement::Refuse(reason) => {
            if let Some(claim) = claim {
                unlock::watch_left(seats, claim, false);
            }
            close_rejected(conn, reason).await;
            anyhow::bail!("seat refused: {reason}");
        }
    }
}

/// What the seat's host is asked for a device that proved `proven` and dialed from `from`, when it
/// came through a friend invite. A browser never did.
fn path_ask(
    host: &SessionHost,
    browser: bool,
    proven: Option<[u8; 32]>,
    from: std::net::SocketAddr,
) -> Option<crate::invites::knocks::PathAsk> {
    let invites = host.invites.as_deref().filter(|_| !browser)?;
    invites.path_ask(&proven?, from)
}

/// How long a browser waits for the browser plane of the seat its own dial started. The seat runs
/// once its management port is up, and the plane binds after that: at the seat host's next look at
/// the box's switch (1 s), or 5 s later when the port was still held. 15 s covers two such retries.
/// A device that came through a friend invite waits as long for its path.
const STARTED_PLANE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// The same wait on a seat this dial didn't start: 8 s covers one retry. A seat whose plane stays
/// down costs every browser this long before its refusal.
const RUNNING_PLANE_WAIT: std::time::Duration = std::time::Duration::from_secs(8);

/// `seat`'s browser plane, asked for at once and then every 500 ms until it answers on the seat's
/// browser port, with `Pending` to the client every [`PENDING_EVERY`] meanwhile. `None` when it
/// didn't answer within `wait`, and placement refuses. Errs once the client is gone.
async fn await_browser_plane(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait: std::time::Duration,
) -> Result<Option<serde_json::Value>> {
    let plane = crate::seats::placement::browser_plane;
    await_browser_plane_with(conn, send, seat, wait, SEAT_ASK_EVERY, PENDING_EVERY, plane).await
}

/// The path `seat`'s host opens as `of` asks, waited for as a browser's plane is.
async fn await_path(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait: std::time::Duration,
    of: crate::invites::knocks::PathAsk,
) -> Result<Option<std::net::SocketAddrV4>> {
    let path = move |seat: &pf_seats::Seat| crate::seats::placement::path(seat, &of);
    await_seat_host(conn, send, seat, wait, SEAT_ASK_EVERY, PENDING_EVERY, path).await
}

/// [`await_browser_plane`] with its timings and its fetch, which a test sets.
pub(crate) async fn await_browser_plane_with<F>(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait_budget: std::time::Duration,
    poll_every: std::time::Duration,
    pending_every: std::time::Duration,
    fetch: F,
) -> Result<Option<serde_json::Value>>
where
    F: Fn(&pf_seats::Seat) -> Option<serde_json::Value> + Send + Sync + 'static,
{
    if seat.browser_port().is_none() {
        return Ok(None);
    }
    let plane = move |seat: &pf_seats::Seat| {
        fetch(seat).filter(|plane| crate::seats::placement::browser_plane_matches(plane, seat))
    };
    await_seat_host(
        conn,
        send,
        seat,
        wait_budget,
        poll_every,
        pending_every,
        plane,
    )
    .await
}

/// How often a dial asks its seat's host again for what it waits for.
const SEAT_ASK_EVERY: std::time::Duration = std::time::Duration::from_millis(500);

/// What `fetch` finds at `seat`'s host, asked at once and then every `poll_every`, with `Pending`
/// to the client every `pending_every` meanwhile. `None` when it found nothing within
/// `wait_budget`. Errs once the client is gone.
async fn await_seat_host<T, F>(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seat: pf_seats::Seat,
    wait_budget: std::time::Duration,
    poll_every: std::time::Duration,
    pending_every: std::time::Duration,
    fetch: F,
) -> Result<Option<T>>
where
    T: Send + 'static,
    F: Fn(&pf_seats::Seat) -> Option<T> + Send + Sync + 'static,
{
    let fetch = Arc::new(fetch);
    let deadline = tokio::time::Instant::now() + wait_budget;
    let mut pending = tokio::time::interval(pending_every);
    pending.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    pending.reset();
    let mut poll = tokio::time::interval(poll_every);
    poll.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = conn.closed() => anyhow::bail!("client left while waiting for its seat's host"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(pending_every, sent).await, Ok(Ok(_))) {
                    anyhow::bail!("client stopped reading while waiting for its seat's host");
                }
            }
            _ = poll.tick() => {
                let s = seat.clone();
                let fetch = Arc::clone(&fetch);
                let found = tokio::task::spawn_blocking(move || fetch(&s))
                    .await
                    .context("seat host poll task")?;
                if found.is_some() {
                    return Ok(found);
                }
                if tokio::time::Instant::now() >= deadline {
                    return Ok(None);
                }
            }
        }
    }
}

/// How long a dial waits for the seat it started. A first logon takes tens of seconds.
const SEAT_START_WAIT: std::time::Duration = std::time::Duration::from_secs(180);

/// The ledger once `account`'s made seat is up, started for this dial when it was down, with
/// `Pending` to the client every [`PENDING_EVERY`] meanwhile. A seat already up, a person's own
/// account, one that went down again and one still down after [`SEAT_START_WAIT`] come back as
/// they stand, and placement answers for them. The flag is whether this dial had to wait for the
/// seat. `pq` is whether the dial is on ML-DSA-87.
async fn start_for_dial(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seats: &Arc<dyn crate::seats::hosts::Seats>,
    snap: crate::seats::Snapshot,
    account: &crate::profiles::OsAccount,
    pq: bool,
) -> Result<(crate::seats::Snapshot, bool)> {
    let Some(id) = snap.row_of(account).map(str::to_string) else {
        return Ok((snap, false));
    };
    let mut moved = false;
    match snap.seat(&id) {
        Some((s, _)) if !s.kind.starts_on_proof() && !start_settled(Some(s), pq, &mut moved) => {}
        _ => return Ok((snap, false)),
    }
    tracing::info!(seat = %id, "starting the seat for a dial");
    crate::seats::wake::start_seat(&id);
    let deadline = tokio::time::Instant::now() + SEAT_START_WAIT;
    let mut pending = tokio::time::interval(PENDING_EVERY);
    let mut poll = tokio::time::interval(std::time::Duration::from_secs(1));
    loop {
        tokio::select! {
            _ = conn.closed() => anyhow::bail!("client left while its seat started"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(PENDING_EVERY, sent).await, Ok(Ok(_))) {
                    anyhow::bail!("client stopped reading while its seat started");
                }
            }
            _ = poll.tick() => {
                let asked = Arc::clone(seats);
                let now = tokio::task::spawn_blocking(move || asked.ledger())
                    .await
                    .context("seat ledger task")?;
                let settled = start_settled(now.seat(&id).map(|(s, _)| s), pq, &mut moved);
                if settled || tokio::time::Instant::now() >= deadline {
                    return Ok((now, true));
                }
            }
        }
    }
}

/// How long a dial waits for the first answer of a host that was just restarted, which listens by
/// then and answers within a second. A host that answers the supervisor and never the door costs
/// each dial this long before it is placed, inside the 15 s a client gives a connect.
const RESTARTED_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Has `seat`'s host restarted for this dial when it doesn't answer `/status`
/// ([`crate::seats::wake::restart_silent`]), with `Pending` to the client at once and every
/// [`PENDING_EVERY`] until the next host answers. `false` when the host answers: nothing is asked
/// of the supervisor and nothing sent. A host that didn't restart refuses the dial.
async fn restart_for_dial(
    conn: &link::SessionLink,
    send: &mut link::CtlSend,
    seats: &Arc<dyn crate::seats::hosts::Seats>,
    seat: &pf_seats::Seat,
) -> Result<bool> {
    let of = seat.clone();
    let there = tokio::task::spawn_blocking(move || crate::seats::occupants(&of))
        .await
        .context("seat host check task")?;
    if there.is_some() {
        return Ok(false);
    }
    tracing::info!(seat = %seat.id, "restarting a silent seat host for a dial");
    let (asked, of) = (Arc::clone(seats), seat.clone());
    let mut restart = tokio::task::spawn_blocking(move || {
        crate::seats::wake::restart_silent(asked.as_ref(), &of)
    });
    let mut pending = tokio::time::interval(PENDING_EVERY);
    let restarted = loop {
        tokio::select! {
            done = &mut restart => break done.context("seat restart task")?,
            _ = conn.closed() => anyhow::bail!("client left while its seat's host restarted"),
            _ = pending.tick() => {
                // Bounded: a peer that stops reading would hold the other arms with this one.
                let sent = punktfunk_core::quic::v2::io::send(&mut *send, &v2msg::Pending { device: None });
                if !matches!(tokio::time::timeout(PENDING_EVERY, sent).await, Ok(Ok(_))) {
                    anyhow::bail!("client stopped reading while its seat's host restarted");
                }
            }
        }
    };
    if let Err(error) = restarted {
        close_rejected(conn, punktfunk_core::reject::RejectReason::SeatUnavailable).await;
        anyhow::bail!("the seat's silent host did not restart: {}", error.message);
    }
    let (seat, answers) = (seat.clone(), crate::seats::occupants);
    let (wait, ask, tell) = (RESTARTED_WAIT, SEAT_ASK_EVERY, PENDING_EVERY);
    await_seat_host(conn, send, seat, wait, ask, tell, answers).await?;
    Ok(true)
}

/// Whether a dial stops waiting on `seat`: up with the pin of its host this dial is sent with
/// (the ML-DSA-87 one for a `pq` dial), gone, or down again once `moved` saw it starting. A
/// seat host mints its ML-DSA-87 certificate after its P-256 one.
fn start_settled(seat: Option<&pf_seats::Seat>, pq: bool, moved: &mut bool) -> bool {
    use pf_seats::RuntimeState::{Failed, Running, Starting, Stopped};
    let Some(seat) = seat else {
        return true;
    };
    let pin = match pq {
        true => &seat.pq_fingerprint,
        false => &seat.fingerprint,
    };
    match seat.runtime.state {
        Running if pin.is_some() => true,
        Starting | Running => {
            *moved = true;
            false
        }
        Failed | Stopped => *moved,
        _ => false,
    }
}

/// How often a redirected guest's seat is asked whether it still plays there.
const SEAT_POLL: std::time::Duration = std::time::Duration::from_secs(5);

/// How long a redirected guest has to show up on its seat: it dials, then the seat brings the
/// picture up before it lists the session.
const SEAT_LANDING: std::time::Duration = std::time::Duration::from_secs(120);

/// How long the seats may stay silent before they no longer hold a guest: a seat host that
/// hangs is not serving anyone.
const SEAT_SILENCE: std::time::Duration = std::time::Duration::from_secs(60);

/// The longest the door holds a redirected device, whatever its seat says: 24 hours, the cap a
/// person's presence on their own account has. The player on a seat controls what it lists.
const SEAT_HOLD_CAP: std::time::Duration =
    std::time::Duration::from_secs(pf_seats::unlock::CAP_SECS.unsigned_abs());

/// Resumes the hold of each redirect record, as the records stood before this host restarted,
/// timed from the record. A "this session" guest the startup sweep kept holds
/// its grant's count again. Spawns tasks, so it runs inside the runtime.
pub(crate) fn hold_guests_kept_at_start(np: &Arc<NativePairing>) {
    let kept: std::collections::HashMap<String, bool> = np
        .take_kept_at_start()
        .into_iter()
        .map(|(fp, landed)| (fp.to_ascii_lowercase(), landed))
        .collect();
    for (fp, sent) in crate::seats::sent::all() {
        let landed = kept.get(&fp).copied();
        let count = landed.map(|_| np.session_started(&fp));
        hold_while_on_seat(count, fp, sent, landed.unwrap_or(false));
    }
}

/// A redirected device plays on its seat after the redirect ended the door's own session. Holds
/// `session`, the session count of a "this session" grant or of an invited device, or a place on
/// a locked profile's list, while the device plays on the seat `sent` names, so either outlasts
/// the play and not the redirect. Only that seat is asked, never past [`SEAT_HOLD_CAP`] from
/// `sent`'s start, and the redirect record ends with the hold. The grace after is the usual one.
/// `landed` is true for a device already seen there.
fn hold_while_on_seat(
    session: impl Send + 'static,
    fp: String,
    sent: crate::seats::sent::Sent,
    mut landed: bool,
) {
    tokio::spawn(async move {
        let started = std::time::Instant::now();
        let mut heard = started;
        loop {
            tokio::time::sleep(SEAT_POLL).await;
            let (seat, who) = (sent.seat.clone(), fp.clone());
            let asked = tokio::task::spawn_blocking(move || crate::seats::plays_on(&seat, &who));
            let here = tokio::time::timeout(SEAT_SILENCE, asked)
                .await
                .ok()
                .and_then(Result::ok)
                .flatten();
            if let Some(here) = here {
                heard = std::time::Instant::now();
                landed |= here;
            }
            let held = crate::clock::unix_secs().saturating_sub(sent.since_unix);
            let held = std::time::Duration::from_secs(u64::try_from(held).unwrap_or(0));
            if hold_over(here, landed, started.elapsed(), heard.elapsed(), held) {
                break;
            }
        }
        crate::seats::sent::forget(&fp, &sent);
        drop(session);
    });
}

/// A redirected device's hold ends once it is off its seat after playing there, or never came,
/// or its seat has said nothing for [`SEAT_SILENCE`], and [`SEAT_HOLD_CAP`] after it began
/// whatever the seat says. `here` is `None` when the seat can't say.
fn hold_over(
    here: Option<bool>,
    landed: bool,
    waited: std::time::Duration,
    silent: std::time::Duration,
    held: std::time::Duration,
) -> bool {
    held >= SEAT_HOLD_CAP
        || match here {
            Some(here) => !here && (landed || waited > SEAT_LANDING),
            None => silent > SEAT_SILENCE,
        }
}

/// The stream thread's body. A probe-only session answers probes and builds nothing; otherwise
/// `source` streams on `common`, after the opening train of a session whose rate the host decides.
/// The virtual source wraps `common` with `display`, and a display prep that started at Welcome
/// (`prep`) takes that context over and streams it.
#[allow(clippy::too_many_arguments)]
fn run_source(
    mut common: StreamCommon,
    source: Punktfunk1Source,
    frames: u32,
    probe_only: bool,
    fit_pin: bool,
    plane: crate::events::Plane,
    peer: std::net::IpAddr,
    display: impl FnOnce(StreamCommon) -> SessionContext,
    prep: Option<stream::PrepHandle>,
) -> Result<()> {
    // A display prep that started at Welcome (Windows) goes unreceived here and
    // aborts into keep-alive: the tag arrives on Start, after the prep began.
    if probe_only {
        let probe_seq = common.probe_seq;
        return stream::probe_only_stream(&mut common, probe_seq);
    }
    // Before any pipeline is built, so its report is here by the time video can leave.
    let (record, decided) = (&common.shared.record, &common.shared.decided);
    stream::train::send(&mut common.session, record.as_ref(), decided.as_deref());
    match source {
        Punktfunk1Source::Software => software_stream(
            &mut common.session,
            common.codec,
            common.intent.mode(),
            common.bitrate_kbps,
            common.life.stop_flag(),
            &common.ends,
            &common.shared.fec_target,
            common.probe_seq,
        ),
        Punktfunk1Source::Synthetic => {
            let opened_as = common.opened_as();
            synthetic_stream(
                &mut common.session,
                frames,
                common.life.stop_flag(),
                &common.ends,
                &common.shared.fec_target,
                common.timing_conn.as_ref(),
                common.probe_seq,
                opened_as,
            )
        }
        Punktfunk1Source::SyntheticAbr(shape) => synthetic_abr_stream(SynthAbrContext {
            common,
            content: shape.content,
            recovery: shape.recovery,
            answer: shape.answer,
            idr_pct: shape.idr_pct,
            bringup_delay: shape.bringup,
            fit_pin,
            plane,
            peer,
        }),
        Punktfunk1Source::Virtual => {
            let ctx = display(common);
            match prep {
                // Display prep started at Welcome: hand it the bound plane's context.
                Some((ctx_tx, prep_thread)) => match ctx_tx.send(ctx) {
                    Ok(()) => match prep_thread.join() {
                        Ok(r) => r,
                        Err(_) => Err(anyhow!("prepared stream thread panicked")),
                    },
                    // Prep died before hand-off (guard/lease unwound): build inline.
                    Err(std::sync::mpsc::SendError(ctx)) => {
                        tracing::warn!(
                            "display-prep thread gone before hand-off — building inline"
                        );
                        virtual_stream(ctx, None)
                    }
                },
                None => virtual_stream(ctx, None),
            }
        }
    }
}

/// What admission resolved for this device: its effective grant mask, deadline and the record's
/// watch. Anonymous (`--open`) and an identity with no record keep full control — nothing on the
/// trust record to enforce.
struct Admission {
    grants: u32,
    deadline_unix: Option<i64>,
    watch: Option<tokio::sync::watch::Receiver<crate::native_pairing::AccessState>>,
    /// When admission ran; Welcome's remaining time counts from here.
    at_unix: i64,
    /// Counts this session while it runs. Held to the end of the session, so an error return or
    /// a cancelled task releases it too — a record granted "this session" is dropped once the
    /// guard falls and nothing reconnects inside the grace.
    session: Option<crate::native_pairing::SessionCountGuard>,
}

/// Grants once at admission, with its two typed refusals: access that expired since the pairing
/// gate, and a library launch without `GRANT_LAUNCH` — refused before the handshake, not a silent
/// bare desktop.
async fn admit(
    host: &SessionHost,
    fp_hex: Option<&str>,
    conn: &link::SessionLink,
    first: &ClientHello,
) -> Result<Admission> {
    let at_unix = crate::clock::unix_secs();
    let (grants, deadline_unix, watch) = match fp_hex {
        Some(fp_hex) => match host.np.admits(fp_hex, at_unix) {
            Some(mask) => {
                // Subscribe before reading the deadline so a racing edit lands in this borrow
                // or as the first change — never in a gap.
                let rx = host.np.subscribe(fp_hex);
                let deadline = rx.borrow().deadline_unix;
                (mask, deadline, Some(rx))
            }
            // Expired between the pairing gate and here: typed expiry, not a setup error.
            None if host.opts.require_pairing => {
                close_rejected(conn, punktfunk_core::reject::RejectReason::AccessExpired).await;
                anyhow::bail!("access expired between admission and session setup");
            }
            // `--open`: unpaired / expired identities keep full control.
            None => (GRANT_ALL, None, None),
        },
        None => (GRANT_ALL, None, None),
    };
    let session = fp_hex.map(|fp_hex| host.np.session_started(fp_hex));
    if let Some(fp_hex) = fp_hex {
        // A browser is told apart by the plane it came in on; any other client says.
        let platform = match conn {
            link::SessionLink::Web(..) => Some("web"),
            _ => first.platform.as_deref(),
        };
        host.np.note_session(fp_hex, platform);
    }
    if grants & GRANT_LAUNCH == 0 && first.hello.launch.is_some() {
        close_rejected(
            conn,
            punktfunk_core::reject::RejectReason::LaunchNotPermitted,
        )
        .await;
        anyhow::bail!("client requested a library launch without the LAUNCH grant");
    }
    Ok(Admission {
        grants,
        deadline_unix,
        watch,
        at_unix,
        session,
    })
}

/// End the session when its connection closes. The first reason wins, so the host's own
/// close (game exit, clean finish) beats the `Lost` this would read it back as.
fn spawn_end_watch(scope: &SessionScope) {
    let (conn, life) = (scope.conn().clone(), scope.life().clone());
    scope.task(async move {
        let reason = conn.closed().await;
        // The client's own rule: anything that is not its quit code is the link going away.
        // A close this host made reads as `Lost` here too, which is why the paths that make
        // one end the session before they call it.
        life.end(if reason.closed_with(QUIT_CODE) {
            crate::events::SessionEndReason::Local
        } else {
            crate::events::SessionEndReason::Lost
        });
    });
}

/// What the session's video leaves spare on the device's link, in bytes a second: the link
/// rate the device measured, less the encoder's rate with its FEC, or less what this
/// session put on the wire of late where that is more. An encoder runs over its target, so
/// the target alone would show room that is not there. A still picture sends less than
/// its target, and the room does not grow into what the next moving one needs. `None`
/// until the device has measured a link rate.
fn video_room(
    shared: &wiring::SessionShared,
    counters: Arc<crate::session_status::SessionCounters>,
) -> punktfunk_core::files::Room {
    let (link, target, fec) = (
        shared.link_kbps.clone(),
        shared.live_bitrate.clone(),
        shared.fec_target.clone(),
    );
    let start = WireRate::new(std::time::Instant::now(), counters.link.egress_bytes());
    let wire = std::sync::Mutex::new(start);
    Arc::new(move || {
        let link = f64::from(link.load(Ordering::Relaxed)) * 125.0;
        let fec = f64::from(fec.load(Ordering::Relaxed));
        let allowed = f64::from(target.load(Ordering::Relaxed)) * 125.0 * (100.0 + fec) / 100.0;
        let mut wire = wire.lock().unwrap_or_else(|e| e.into_inner());
        let sent = wire.read(std::time::Instant::now(), counters.link.egress_bytes());
        (link != 0.0).then(|| (link - allowed.max(sent)).max(0.0))
    })
}

/// Bytes a second a session's sender put on the wire, read over half a second or more.
struct WireRate {
    at: std::time::Instant,
    bytes: u64,
    rate: f64,
}

impl WireRate {
    /// A rate over less time than this is one frame's burst, or the gap after it.
    const OVER: std::time::Duration = std::time::Duration::from_millis(500);

    fn new(at: std::time::Instant, bytes: u64) -> WireRate {
        let rate = 0.0;
        WireRate { at, bytes, rate }
    }

    /// The rate at `now`, with the sender's count at `bytes`.
    fn read(&mut self, now: std::time::Instant, bytes: u64) -> f64 {
        let since = now.saturating_duration_since(self.at);
        if since >= Self::OVER {
            self.rate = bytes.saturating_sub(self.bytes) as f64 / since.as_secs_f64();
            (self.at, self.bytes) = (now, bytes);
        }
        self.rate
    }
}

/// The clipboard coordinator. Without CLIPBOARD at the start it never starts (a watcher that
/// doesn't exist can't leak): an inert handle keeps the control task's arms uniform, and the
/// decline loop answers stray fetches instead of leaving them open. A running coordinator reads
/// the live `grants` at each use and owns every fetch, on both QUIC and WebTransport sessions.
/// Copied files and drag-out stay on QUIC, so browsers take no files. `room` holds what the host
/// sends of its own files under what the video leaves spare. The handle carries where dragged
/// files are kept ([`shows_drags`]).
pub(crate) async fn start_clipboard(
    conn: &link::SessionLink,
    grants: Arc<AtomicU32>,
    enabled: Arc<AtomicBool>,
    target: pf_clipboard::ClipTarget,
    room: punktfunk_core::files::Room,
) -> pf_clipboard::ClipCoord {
    #[cfg(test)]
    if let Some(clip) = tests::scripted_clipboard() {
        return clip;
    }
    let (copied, drags) = if let Some(quic) = conn.as_quic() {
        let takes_files = pf_clipboard::takes_files();
        let files = pf_clipboard::receive::Receiver::new(
            sent_files::desk(),
            grants.clone(),
            enabled.clone(),
            takes_files,
            room,
        );
        let copied = files.plane();
        files.attend(quic);
        let drags = shows_drags(&target).then(|| pf_clipboard::Drags {
            plane: copied.clone(),
            map: pf_clipboard::dragout::Covers::map,
        });
        (copied, drags)
    } else {
        // Copied files stay on QUIC, so browsers take none.
        (
            pf_clipboard::copies::Plane::new(grants.clone(), enabled.clone(), false),
            None,
        )
    };
    let clip_conn = conn.clip_conn();
    let mut clip = None;
    if grants.load(Ordering::Relaxed) & GRANT_CLIPBOARD != 0 {
        clip = pf_clipboard::start(clip_conn.clone(), enabled, grants, target, copied).await;
    }
    if clip.is_none() && pf_clipboard::enabled() {
        pf_clipboard::spawn_decline_loop(clip_conn);
    }
    let clip = clip.unwrap_or_else(pf_clipboard::ClipCoord::inert);
    pf_clipboard::ClipCoord { drags, ..clip }
}

/// Whether a session whose clipboard is `target` can show its device a drag: a Linux
/// desktop this host shares the clipboard of, with a setting that takes files. A desktop
/// with no layer shell answers each ask with no files.
fn shows_drags(target: &pf_clipboard::ClipTarget) -> bool {
    let desk = matches!(target, pf_clipboard::ClipTarget::Session);
    cfg!(target_os = "linux") && desk && pf_clipboard::takes_files()
}

/// `--desk-clipboard`: a session with no compositor shares the clipboard of the desktop the
/// process env names. The network rig sets it, to measure a paste beside a synthetic stream.
pub static DESK_CLIPBOARD: AtomicBool = AtomicBool::new(false);

/// The clipboard a session on `compositor` shares. One that keeps its own (gamescope, on its
/// Xwayland) gets that; the desktop the process env names is somebody else's.
fn clip_target(
    compositor: Option<crate::vdisplay::Compositor>,
    gamescope_xwayland: &pf_clipboard::GamescopeXwayland,
) -> pf_clipboard::ClipTarget {
    match compositor {
        None if DESK_CLIPBOARD.load(Ordering::Relaxed) => pf_clipboard::ClipTarget::Session,
        None => pf_clipboard::ClipTarget::None,
        Some(c) if c.has_own_clipboard() => {
            pf_clipboard::ClipTarget::Gamescope(gamescope_xwayland.clone())
        }
        Some(_) => pf_clipboard::ClipTarget::Session,
    }
}

/// Trust-store name (a console rename wins), else the sanitized Hello name. `None` if nameless.
/// Events, hook filters, the stream marker and the tray all show this one.
fn client_name(np: &NativePairing, fp_hex: Option<&str>, hello: &Hello) -> Option<String> {
    fp_hex
        .and_then(|fp| np.list().into_iter().find(|c| c.fingerprint == fp))
        .map(|c| c.name)
        .or_else(|| {
            let raw = hello.name.as_deref().unwrap_or("").trim();
            (!raw.is_empty())
                .then(|| crate::native_pairing::sanitize_device_name(raw, fp_hex.unwrap_or("")))
        })
}

/// `ClientConnected` now, and `ClientDisconnected` with its reason once the connection closes.
fn emit_connected(scope: &SessionScope, client: crate::events::ClientRef) {
    crate::events::emit(crate::events::EventKind::ClientConnected {
        client: client.clone(),
    });
    let conn = scope.conn().clone();
    scope.task(async move {
        let reason = conn.closed().await;
        let why = if reason.closed_with(QUIT_CODE) {
            crate::events::DisconnectReason::Quit
        } else if matches!(reason, link::LinkClosed::TimedOut) {
            crate::events::DisconnectReason::Timeout
        } else {
            crate::events::DisconnectReason::Error
        };
        crate::events::emit(crate::events::EventKind::ClientDisconnected {
            client,
            reason: why,
        });
    });
}

/// HDR10 baseline at start, from the client's display volume (`Hello::display_hdr`, which
/// its EDID advertises), else generic HDR10. The virtual stream then sends the source's real
/// mastering on capture start and keyframes; this covers synthetic and the pre-capture gap.
fn send_hdr_baseline(conn: &link::SessionLink, display_hdr: Option<punktfunk_core::quic::HdrMeta>) {
    let meta = crate::encode::hdr_meta_to_wire(display_hdr.map_or_else(
        pf_frame::hdr::generic_hdr10,
        crate::encode::hdr_meta_from_wire,
    ));
    let _ = conn.send_datagram(punktfunk_core::quic::encode_hdr_meta_datagram(&meta));
    tracing::info!(
        client_volume = display_hdr.is_some(),
        "sent HDR10 static metadata (0xCE baseline)"
    );
}

/// `PUNKTFUNK_TEST_FEEDBACK=1` on the synthetic source: rumble (0xCA) and HID output (0xCD)
/// for a loopback client, with no real pad.
fn send_test_feedback(conn: &link::SessionLink) {
    use punktfunk_core::quic::HidOutput;
    // 400 ms TTL + both trigger motors. Trigger levels differ from each other and the
    // handles so a wrong-offset decoder cannot hide behind a plausible zero.
    let d =
        punktfunk_core::quic::encode_rumble_datagram_v3(0, 0x4000, 0x8000, 0, 400, 0x2000, 0x6000);
    let _ = conn.send_datagram(d.to_vec());
    for h in [
        HidOutput::Led {
            pad: 0,
            r: 10,
            g: 20,
            b: 30,
        },
        HidOutput::PlayerLeds {
            pad: 0,
            bits: 0b00100,
        },
        HidOutput::Trigger {
            pad: 0,
            which: 1,
            effect: vec![0x21, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
        },
    ] {
        let _ = conn.send_datagram(h.encode());
    }
    tracing::info!("PUNKTFUNK_TEST_FEEDBACK: scripted rumble + hidout burst sent");
}

/// A seat's own host, or the owner's on the owner's row in its headless session: every session
/// it serves plays the seat's desktop or Game Mode on shared planes and follows a switch. The
/// owner's host at the desk plays as the box's.
#[cfg(target_os = "linux")]
pub(crate) fn plays_seat_mode() -> bool {
    pf_paths::seat::role().runs_seat_session()
}

/// A seat profile whose bare connect opens Big Picture in its own gamescope.
pub(crate) fn opens_big_picture(profile: &crate::profiles::Resolved) -> bool {
    matches!(profile.os_account, crate::profiles::OsAccount::Seat { .. })
        && profile.home == crate::profiles::Home::Bigpicture
}

type BoundPlane = (
    Box<dyn punktfunk_core::transport::Transport>,
    Option<std::net::UdpSocket>,
    punktfunk_core::session::MediaV2,
);

/// The video transport, the media socket's clone for the `wire egress` probe, and the media
/// framing. A browser's video rides its WebTransport datagrams, unsealed inside that
/// encryption; a native session's leaves from the endpoint's socket toward the connection's
/// validated address, keyed from its exporter.
/// `clear_placement`: the client agreed to read sealed packets by their clear header.
fn bind_data_plane(
    data_plane: DataPlane,
    bringup: &crate::bringup::Trace,
    clear_placement: bool,
    offload: Arc<AtomicBool>,
) -> Result<BoundPlane> {
    bringup.mark("plane_bound");
    match data_plane {
        DataPlane::Web(plane) => {
            let v2 = plane.v2().clone();
            let media = punktfunk_core::session::MediaV2 {
                clock_origin_ns: v2.clock.origin_ns(),
                keys: None,
                clock: Some(v2.clock.clone()),
                clear_placement: false,
            };
            Ok((Box::new(plane), None, media))
        }
        DataPlane::Shared(v2) => {
            let suite = v2
                .suite()
                .ok_or_else(|| anyhow!("punktfunk/2 session reached media with no suite"))?;
            let keys = endpoint::media_keys(&v2.conn, &v2.session_id, suite)
                .ok_or_else(|| anyhow!("punktfunk/2 media keys: exporter refused"))?;
            let mut sender = punktfunk_core::transport::shared::MediaSender::new(
                &v2.media_socket,
                v2.conn.clone(),
            )
            .context("punktfunk/2 media sender")?;
            sender.set_offload_switch(offload);
            let media = punktfunk_core::session::MediaV2 {
                clock_origin_ns: v2.clock.origin_ns(),
                keys: Some(keys),
                clock: Some(v2.clock.clone()),
                clear_placement,
            };
            Ok((Box::new(sender), v2.media_socket.try_clone().ok(), media))
        }
    }
}

/// The isolation id a profile streams under: the head of its id. Short enough for a socket name,
/// and stable, so keep-alive hands a kept spawn back to the same profile.
#[cfg(target_os = "linux")]
fn isolation_id(profile_id: &str) -> String {
    profile_id[..profile_id.len().min(8)].to_string()
}

/// Isolation ids of the sessions streaming now. A second session on one profile is
/// `<id>-2`: planes of its own, and no claim on the first one's kept display.
#[cfg(target_os = "linux")]
static LIVE_ISOLATIONS: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// An isolation id held for one session; dropping it frees the id.
#[cfg(target_os = "linux")]
struct IsolationClaim(String);

/// Only Linux has isolated sessions.
#[cfg(not(target_os = "linux"))]
enum IsolationClaim {}

#[cfg(target_os = "linux")]
impl IsolationClaim {
    /// Claim `base`, or the first `base-<n>` no live session holds.
    fn take(base: &str) -> IsolationClaim {
        let mut live = LIVE_ISOLATIONS.lock().unwrap_or_else(|e| e.into_inner());
        let id = std::iter::once(base.to_string())
            .chain((2..).map(|n| format!("{base}-{n}")))
            .find(|id| !live.contains(id))
            .unwrap_or_else(|| base.to_string());
        live.push(id.clone());
        IsolationClaim(id)
    }
}

#[cfg(target_os = "linux")]
impl Drop for IsolationClaim {
    fn drop(&mut self) {
        let mut live = LIVE_ISOLATIONS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = live.iter().position(|id| id == &self.0) {
            live.swap_remove(at);
        }
    }
}

/// An isolation id's sink and mic, which its displays announce themselves to. A display that the
/// session streaming now starts gets a sink at that session's capture rate.
#[cfg(target_os = "linux")]
struct SessionAudio {
    audio: Arc<crate::audio::IsolatedAudio>,
    rate_hz: AtomicU32,
}

#[cfg(target_os = "linux")]
impl crate::vdisplay::AudioNodes for SessionAudio {
    fn display_starts(&self) {
        let rate_hz = self.rate_hz.load(Ordering::Relaxed);
        if let Err(e) = self.audio.display_starts(rate_hz) {
            tracing::warn!(error = %format!("{e:#}"), "isolated stream sink not made — the game's sound goes to the box's output");
        }
    }

    fn display_ends(&self) {
        self.audio.display_ends();
    }
}

/// The sink and mic of every isolation id that a session or a kept display still holds.
#[cfg(target_os = "linux")]
static ISOLATED_AUDIO: std::sync::Mutex<
    std::collections::BTreeMap<String, std::sync::Weak<SessionAudio>>,
> = std::sync::Mutex::new(std::collections::BTreeMap::new());

/// `id`'s sink and mic, when something still holds them.
#[cfg(target_os = "linux")]
fn held_audio(id: &str) -> Option<Arc<SessionAudio>> {
    let held = ISOLATED_AUDIO.lock().unwrap_or_else(|e| e.into_inner());
    held.get(id).and_then(std::sync::Weak::upgrade)
}

/// `id`'s sink and mic: the ones a kept display's apps already play into, else new ones.
#[cfg(target_os = "linux")]
fn isolated_audio(id: &str, sink: &str, mic_source: &str) -> Arc<SessionAudio> {
    if let Some(audio) = held_audio(id) {
        return audio;
    }
    let audio = Arc::new(SessionAudio {
        audio: Arc::new(crate::audio::IsolatedAudio::start(
            sink.to_string(),
            mic_source.to_string(),
        )),
        rate_hz: AtomicU32::new(crate::audio::SAMPLE_RATE),
    });
    let mut held = ISOLATED_AUDIO.lock().unwrap_or_else(|e| e.into_inner());
    held.retain(|_, audio| audio.strong_count() > 0);
    held.insert(id.to_string(), Arc::downgrade(&audio));
    audio
}

/// Whether a session that joins nobody gets planes of its own. A seat's own session stays on the
/// shared ones: a switch moves it to the desktop.
#[cfg(target_os = "linux")]
fn gets_own_planes(
    compositor: Option<crate::vdisplay::Compositor>,
    route: Option<&crate::vdisplay::GamescopeRoute>,
) -> bool {
    compositor.is_some_and(|c| crate::compositor_route::session_is_isolated(c, route))
        && !plays_seat_mode()
}

/// Claim the isolation id a session on `profile_id` streams under, and read the rate of the sink
/// that a running display holds for it. A sink whose display died goes first: no app plays into
/// it, and its rate would bind the next one. Blocks on PipeWire.
#[cfg(target_os = "linux")]
fn claim_isolation(profile_id: &str) -> (IsolationClaim, Option<u32>) {
    let claim = IsolationClaim::take(&isolation_id(profile_id));
    let audio = held_audio(&claim.0);
    if let Some(held) = &audio {
        if !crate::vdisplay::registry::isolation_lives(&claim.0) {
            held.audio.close_sink();
        }
    }
    let rate_hz = audio.and_then(|a| a.audio.held_rate());
    (claim, rate_hz)
}

/// The isolated planes `id` streams on, and the owner of its sink and mic. `id` is also the
/// registry's reuse key. A display this session starts makes the sink at `rate_hz`, this
/// session's capture rate.
#[cfg(target_os = "linux")]
fn session_isolation(
    id: &str,
    rate_hz: u32,
) -> (crate::vdisplay::SessionIsolation, Arc<SessionAudio>) {
    let sink = format!("{}{id}", crate::audio::ISOLATED_SINK_PREFIX);
    let mic_source = format!("punktfunk-mic-{id}");
    let audio = isolated_audio(id, &sink, &mic_source);
    audio.rate_hz.store(rate_hz, Ordering::Relaxed);
    let mut iso =
        crate::vdisplay::SessionIsolation::new(id.to_string(), Some(sink), Some(mic_source));
    iso.audio = Some(crate::vdisplay::AudioHold::new(audio.clone()));
    (iso, audio)
}

#[cfg(test)]
pub(crate) mod tests;
