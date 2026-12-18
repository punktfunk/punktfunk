//! GameStream control plane: mDNS, nvhttp (serverinfo + pairing), RTSP, and the
//! ENet control stream. `tokio`/`axum` live here; the per-frame path is
//! `stream`/`video`/`audio` on their own threads.
//!
//! Evidence: `design/gamestream-host-plan.md`.

// Moonlight modules and `rusty_enet`/`rsa` exist only with `feature = "gamestream"`.
// Ports and pairing persistence stay in every build; `tls` is the crate's `https`.
#[cfg(feature = "gamestream")]
pub mod apps;
#[cfg(feature = "gamestream")]
mod audio;
#[cfg(feature = "gamestream")]
pub(crate) mod cert;
#[cfg(feature = "gamestream")]
mod control;
/// The control stream's codec, apart so a fuzz target can include the file.
#[cfg(feature = "gamestream")]
mod control_wire;
#[cfg(feature = "gamestream")]
mod crypto;
#[cfg(feature = "gamestream")]
pub mod gamepad;
#[cfg(feature = "gamestream")]
mod input;
#[cfg(feature = "gamestream")]
mod mdns;
#[cfg(feature = "gamestream")]
pub(crate) mod nvhttp;
#[cfg(feature = "gamestream")]
pub mod pairing;
/// Moonlight `SS_PEN`/`SS_TOUCH` → native pen / wire touch. See `design/pen-tablet-input.md`.
#[cfg(feature = "gamestream")]
mod pen;
#[cfg(feature = "gamestream")]
mod rtsp;
/// The RTSP text layer, apart so a fuzz target can include the file.
#[cfg(feature = "gamestream")]
mod rtsp_wire;
#[cfg(feature = "gamestream")]
mod serverinfo;
#[cfg(feature = "gamestream")]
pub(crate) mod stream;
#[cfg(all(feature = "gamestream", any(target_os = "windows", test)))]
mod uso;
// The GameStream modules name it by this path.
#[cfg(feature = "gamestream")]
pub(crate) use crate::https as tls;
#[cfg(feature = "gamestream")]
mod video;

use crate::host::AppState;
#[cfg(feature = "gamestream")]
use anyhow::Context;
use anyhow::Result;
#[cfg(feature = "gamestream")]
use std::net::{IpAddr, UdpSocket};
use std::sync::Arc;

/// nvhttp ports. Moonlight derives every stream port as an offset from HTTP 47989.
pub const HTTP_PORT: u16 = 47989;
pub const HTTPS_PORT: u16 = 47984;
pub const RTSP_PORT: u16 = 48010;
pub const VIDEO_PORT: u16 = 47998;
pub const CONTROL_PORT: u16 = 47999;
pub const AUDIO_PORT: u16 = 48000;

/// Per-session A/V ping payload. SETUP hex-encodes these 8 bytes as 16 characters the client echoes.
#[cfg(feature = "gamestream")]
pub const AV_PING_LEN: usize = 8;

/// Grace after an unverified owner datagram, before adopting it as the media endpoint.
#[cfg(feature = "gamestream")]
const AV_PING_GRACE: std::time::Duration = std::time::Duration::from_secs(2);

/// Hard wait for any owner datagram on a media port.
#[cfg(feature = "gamestream")]
const AV_PING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// True when `datagram` starts with this session's ping: SETUP ASCII hex or the raw 8 bytes.
/// Trailing bytes are allowed (`SS_PING` appends a sequence). Compared constant-time.
#[cfg(feature = "gamestream")]
fn ping_matches(datagram: &[u8], expect: &[u8; AV_PING_LEN]) -> bool {
    let hex = hex::encode(expect);
    let ascii =
        datagram.len() >= hex.len() && crypto::ct_eq(&datagram[..hex.len()], hex.as_bytes());
    let raw = datagram.len() >= expect.len() && crypto::ct_eq(&datagram[..expect.len()], expect);
    ascii || raw
}

/// True when a failed UDP read lost one datagram and the socket still reads. Windows reports a
/// datagram longer than the buffer (`WSAEMSGSIZE`) and an ICMP error for an earlier send
/// (`WSAECONNRESET`, `WSAENETRESET`) this way. A reader skips the datagram and keeps reading.
#[cfg(feature = "gamestream")]
pub(crate) fn is_dropped_datagram(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{ConnectionRefused, ConnectionReset};
    matches!(e.kind(), ConnectionReset | ConnectionRefused)
        || (cfg!(windows) && matches!(e.raw_os_error(), Some(10040 | 10052)))
}

/// A full send buffer: this packet is lost, the client is still there. Narrower than
/// `uso::is_transient_io`: a refused or reset send still means the client is gone.
/// `WSAENOBUFS` has no stable `ErrorKind`, so it is matched raw.
#[cfg(feature = "gamestream")]
pub(crate) fn is_buffer_full(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::WouldBlock || (cfg!(windows) && e.raw_os_error() == Some(10055))
    // WSAENOBUFS
}

/// Learn a media stream's client UDP endpoint from the first datagram that belongs to this session.
///
/// Source IP is a filter, not a proof: only the launch owner's packets are considered, but a
/// NAT neighbour or spoofed peer can share that address. The per-session ping minted at
/// `/launch` is the proof; a racer who never saw it cannot produce it.
///
/// The payload check prefers rather than requires. The wire reference does not pin the
/// encoding, so a hard gate would black-screen a correct client. An unverified owner
/// datagram is held and adopted only if the grace window expires with nothing better.
///
/// A read that lost one datagram ([`is_dropped_datagram`]) is skipped. Any other failed read
/// ends the wait.
#[cfg(feature = "gamestream")]
pub fn learn_client_endpoint(
    sock: &UdpSocket,
    label: &str,
    owner_ip: Option<IpAddr>,
    expect: &[u8; AV_PING_LEN],
) -> Result<std::net::SocketAddr> {
    let start = std::time::Instant::now();
    let deadline = start + AV_PING_TIMEOUT;
    let mut probe = [0u8; 256];
    // First unverified owner datagram, copied because `probe` is overwritten by later reads.
    let mut fallback: Option<(std::net::SocketAddr, Vec<u8>)> = None;
    let mut grace = deadline;
    loop {
        let remaining = grace.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        sock.set_read_timeout(Some(remaining))?;
        // Timeout here is the grace window, not a failure, once a fallback is in hand.
        let (n, src) = match sock.recv_from(&mut probe) {
            Ok(got) => got,
            Err(e) if is_dropped_datagram(&e) => continue,
            Err(_) => break,
        };
        if owner_ip.is_some_and(|ip| ip != src.ip()) {
            continue;
        }
        if ping_matches(&probe[..n], expect) {
            tracing::info!(%src, "{label}: client endpoint learned (ping payload verified)");
            return Ok(src);
        }
        if fallback.is_none() {
            fallback = Some((src, probe[..n.min(32)].to_vec()));
            grace = (std::time::Instant::now() + AV_PING_GRACE).min(deadline);
        }
    }
    match fallback {
        Some((src, head)) => {
            tracing::warn!(
                %src,
                bytes = %hex::encode(&head),
                "{label}: first datagram did not carry this session's ping payload — adopting it anyway (source-IP-bound only); report these bytes, they pin the wire encoding"
            );
            Ok(src)
        }
        None => anyhow::bail!("{label}: no client ping from the launch owner within 10s"),
    }
}

/// Advertised host version. Major ≥ 7 tells Moonlight to use SHA-256 for pairing.
pub const APP_VERSION: &str = "7.1.431.-1";
pub const GFE_VERSION: &str = "3.23.0.74";
/// `ServerCodecModeSupport` bits from moonlight-common-c `src/Limelight.h`:
/// SCM_H264 0x1, SCM_HEVC 0x100, SCM_HEVC_MAIN10 0x200, SCM_AV1_MAIN8 0x10000, SCM_AV1_MAIN10 0x20000.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_H264: u32 = 0x0000_0001;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_HEVC: u32 = 0x0000_0100;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_HEVC_MAIN10: u32 = 0x0000_0200;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_AV1_MAIN8: u32 = 0x0001_0000;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_AV1_MAIN10: u32 = 0x0002_0000;
/// PyroWave profile bits of the GameStream PyroWave extension Moonlight forks speak: 8-bit
/// 4:2:0, 8-bit 4:4:4, 10-bit 4:2:0 and 10-bit 4:4:4. Clients select PyroWave only on an
/// explicit user choice.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_PYROWAVE: u32 = 0x0080_0000;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_PYROWAVE_444: u32 = 0x0100_0000;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_PYROWAVE_HDR10: u32 = 0x0200_0000;
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SCM_PYROWAVE_HDR10_444: u32 = 0x0400_0000;
/// Names the PyroWave v1 bitstream by a pyrowave commit that speaks it. Clients refuse an
/// ID they don't know, and v1 is frozen, so a vendor bump keeps this value.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const PYROWAVE_BITSTREAM_ID: &str = "c0b997f8";
/// SDR baseline: H.264 + HEVC Main + AV1 Main 8-bit. HEVC Main10 is layered at runtime by
/// `serverinfo::codec_mode_support` only when [`host_hdr_capable`] is true — a non-HDR host
/// must not advertise a mode it cannot produce. 4:4:4 stays off; stock Moonlight is 4:2:0.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub const SERVER_CODEC_MODE_SUPPORT: u32 = SCM_H264 | SCM_HEVC | SCM_AV1_MAIN8;

/// Whether some catalog entry's launch can be HDR: the 10-bit codec bits in serverinfo,
/// which Moonlight needs before it asks for HDR at all. Each launch's own answer is
/// [`launch_hdr_capable`], rechecked at RTSP.
///
/// Moonlight polls serverinfo every few seconds, and an answer resolves the gamescope
/// route, which logs and may run `gamescope`. An answer is reused for [`HDR_ADVERT_TTL`].
#[cfg(feature = "gamestream")]
pub fn host_hdr_capable(encoder: &crate::encode::Resolved) -> bool {
    static LAST: std::sync::Mutex<Option<(std::time::Instant, bool)>> = std::sync::Mutex::new(None);
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, hdr)) = last.filter(|(at, _)| at.elapsed() < HDR_ADVERT_TTL) {
        return hdr;
    }
    let hdr = apps::hdr_by_entry(&apps::catalog(), encoder).any(|hdr| hdr);
    *last = Some((std::time::Instant::now(), hdr));
    hdr
}

/// 30 s: one route check per half minute of polling; a policy change shows within that.
#[cfg(feature = "gamestream")]
const HDR_ADVERT_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether a GameStream launch can deliver HDR (10-bit BT.2020 PQ). `pin` is the entry's
/// own compositor; `launches` is whether it runs a command, which the game-session policy
/// routes on. Gates the entry's `IsHdrSupported` and, with the live capture checks at
/// RTSP, honoring `dynamicRangeMode`. Behind `PUNKTFUNK_10BIT` (default on).
///
/// Windows: always true once the policy is on — the IDD capturer can enable PQ on the
/// virtual display. Linux: portal sessions claim yes (HDR is a live monitor fact, rechecked
/// at RTSP via [`pf_capture::gnome_hdr_monitor_active`]); a virtual output asks
/// [`crate::capture::capturer_supports_hdr_for`] about the compositor and gamescope route
/// this launch opens. Both Linux arms also need `encoder` to encode 10-bit, as macOS, whose
/// launches all capture through one backend, does.
pub fn launch_hdr_capable(
    pin: Option<crate::vdisplay::Compositor>,
    launches: bool,
    encoder: &crate::encode::Resolved,
) -> bool {
    if !pf_host_config::config().ten_bit {
        return false;
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (pin, launches, encoder);
        true
    }
    #[cfg(target_os = "linux")]
    {
        let source_can_hdr = match pf_host_config::config().video_source.as_deref() {
            Some("portal") => true,
            _ => launch_compositor(
                pin,
                pf_host_config::config().compositor.is_some(),
                // Host policy only, as `stream::open_gs_virtual_source` asks it.
                || crate::vdisplay::wants_dedicated_game_session(launches, None, false),
                || crate::vdisplay::detect().ok(),
            )
            .is_some_and(|(c, dedicated)| {
                let route = crate::vdisplay::resolve_gamescope_route(c, dedicated);
                crate::capture::capturer_supports_hdr_for(Some(c), route.as_ref(), encoder)
            }),
        };
        // Which bits get advertised is `serverinfo::apply_hdr`; whether this session's codec
        // can carry it is the RTSP honor.
        source_can_hdr
            && (encoder.can_encode_10bit(crate::encode::Codec::H265)
                || encoder.can_encode_10bit(crate::encode::Codec::Av1))
    }
    #[cfg(target_os = "macos")]
    {
        let _ = (pin, launches);
        let macos = Some(crate::vdisplay::Compositor::MacOs);
        crate::capture::capturer_supports_hdr_for(macos, None, encoder)
            && (encoder.can_encode_10bit(crate::encode::Codec::H265)
                || encoder.can_encode_10bit(crate::encode::Codec::Av1))
    }
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    {
        let _ = (pin, launches, encoder);
        false
    }
}

/// The compositor a launch lands on, and whether gamescope runs it as a dedicated spawn:
/// the entry's own compositor, else a dedicated gamescope when the policy asks and no
/// `PUNKTFUNK_COMPOSITOR` pin outranks it, else the `live` session. The order
/// `stream::open_gs_virtual_source` and `compositor_route::resolve_compositor` resolve in.
#[cfg(any(target_os = "linux", test))]
fn launch_compositor(
    pin: Option<crate::vdisplay::Compositor>,
    operator_pin: bool,
    dedicated: impl FnOnce() -> bool,
    live: impl FnOnce() -> Option<crate::vdisplay::Compositor>,
) -> Option<(crate::vdisplay::Compositor, bool)> {
    if let Some(c) = pin {
        return Some((c, false));
    }
    if !operator_pin && dedicated() {
        return Some((crate::vdisplay::Compositor::Gamescope, true));
    }
    live().map(|c| (c, false))
}

/// See [`GsState::video_hdr`].
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub type VideoHdr = std::sync::Arc<std::sync::Mutex<Option<pf_frame::HdrMeta>>>;

/// Cumulative client-loss telemetry from the control stream's `0x0201` loss stats and
/// `0x5502` FEC status.
/// Control thread adds; video thread's 1 Hz step reads deltas — no lock, no reset.
#[derive(Default)]
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub struct GsLossStats {
    pub lost: std::sync::atomic::AtomicU64,
    /// A report with `lost == 0` is a healthy heartbeat.
    pub reports: std::sync::atomic::AtomicU64,
}

/// Client `/launch` parameters, shared with RTSP and the media stages.
#[derive(Clone, Copy, Debug)]
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub struct LaunchSession {
    /// AES-128 key for RTSP/control/video/audio (`rikey`).
    pub gcm_key: [u8; 16],
    /// Seeds the audio AES-CBC IV (`rikeyid`).
    pub rikeyid: i32,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// `/launch?appid=N` — app-catalog entry for this session.
    pub appid: u32,
    /// `localAudioPlayMode=1`: the player wants sound on the host too.
    pub host_audio: bool,
    /// Source IP of the paired HTTPS client that issued `/launch`. Unauthenticated
    /// RTSP/UDP binds to this so an unpaired peer cannot ride the launch. `None` if
    /// the address could not be captured (RTSP then falls back to launch-present only).
    pub peer_ip: Option<std::net::IpAddr>,
    /// SHA-256 cert fingerprint of the paired client that owns this session. Mode-conflict
    /// admission compares it to tell a same-client re-launch (always allowed) from a different
    /// client (subject to `mode_conflict`). `[u8; 32]` keeps [`LaunchSession`] `Copy`; `None`
    /// when the peer cert could not be read.
    pub owner_fp: Option<[u8; 32]>,
}

/// The Moonlight plane's slice of [`AppState`] ([`AppState::gs`](crate::host::AppState::gs)).
#[cfg(feature = "gamestream")]
pub struct GsState {
    /// GameStream RSA-2048 identity. Moonlight pins it; pairing hashes bind its X.509 bytes.
    /// Native planes present `crate::identity` instead.
    pub identity: cert::ServerIdentity,
    pub pairing: pairing::Pairing,
    /// Bound only while `paired` is non-empty. See [`sync_control`].
    pub(crate) control_gate: control::Gate,
    /// This session's A/V ping payload, minted by `/launch` and `/resume`. Not in
    /// [`LaunchSession`]: the client does not supply it, and resume re-mints while that
    /// struct's keys may not. See [`learn_client_endpoint`].
    pub av_ping: std::sync::atomic::AtomicU64,
    /// RTSP ANNOUNCE video config, consumed on PLAY.
    pub stream: std::sync::Mutex<Option<stream::StreamConfig>>,
    /// RTSP ANNOUNCE audio parameters. Defaults to stereo when the client never ANNOUNCEs them.
    pub audio_params: std::sync::Mutex<audio::AudioParams>,
    /// The display's admission stop flag: raised when another client steals it.
    /// Read by [`AppState::end_if_preempted`](crate::host::AppState::end_if_preempted).
    pub preempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Mastering metadata of the frames the video thread encodes, `None` while they are SDR.
    /// [`control`] tells the client each change (`0x010e`).
    pub video_hdr: VideoHdr,
    /// The running video source's poke, which ends the stream loop's tick wait. [`control`]
    /// fires it on a recovery ask, so the ask goes out at once. `None` without a stream.
    pub video_poke: crate::capture::PokeSlot,
    /// Persistent screen capturer, reused across streams. A stream whose reuse keys
    /// ([`stream::PooledCapturer`], HDR among them) differ drops it and opens a fresh session.
    pub video_cap: stream::CapturerSlot,
    /// The native session this launch shares a screen with, set by every `/launch`.
    pub joined: std::sync::Mutex<Option<GsJoin>>,
    /// This launch's row in the display table, from `/launch` until PLAY hands it to the
    /// stream: a native connect in between conflicts with it. The session's end drops it.
    pub hold: std::sync::Mutex<Option<crate::vdisplay::admission::Reservation>>,
}

/// `mode_conflict: join` onto a native session: the owner's mode and display.
#[cfg(feature = "gamestream")]
pub type GsJoin = ((u32, u32, u32), crate::vdisplay::admission::LiveDisplay);

#[cfg(feature = "gamestream")]
impl GsState {
    pub fn new(identity: cert::ServerIdentity) -> GsState {
        GsState {
            identity,
            pairing: pairing::Pairing::new(),
            control_gate: control::Gate::new(),
            av_ping: std::sync::atomic::AtomicU64::new(0),
            stream: std::sync::Mutex::new(None),
            audio_params: std::sync::Mutex::new(audio::AudioParams::default()),
            preempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            video_hdr: VideoHdr::default(),
            video_poke: Default::default(),
            video_cap: std::sync::Arc::new(std::sync::Mutex::new(None)),
            joined: std::sync::Mutex::new(None),
            hold: std::sync::Mutex::new(None),
        }
    }
}

#[cfg(feature = "gamestream")]
impl AppState {
    /// End the session if another client stole its display since the last call. A steal is
    /// a drop, not a quit: the display lingers for the stealer, as a native victim's does.
    /// The summary says `stolen`, as a native victim's does.
    pub(crate) fn end_if_preempted(&self) -> bool {
        if !self
            .gs
            .preempted
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return false;
        }
        let stolen = crate::events::SessionEndReason::Stolen;
        crate::session_status::end_on(crate::events::Plane::Gamestream, stolen);
        self.end_session("another client took the display");
        true
    }

    /// End the session because the client is gone: its control stream closed, or a send to it
    /// failed. A drop, not a quit, as a native session's lost link.
    pub(crate) fn end_lost(&self, why: &str) {
        let lost = crate::events::SessionEndReason::Lost;
        crate::session_status::end_on(crate::events::Plane::Gamestream, lost);
        self.end_session(why);
    }

    /// Mint a fresh A/V ping for `/launch` or `/resume`. Must run before the client's RTSP SETUP.
    pub fn mint_av_ping(&self) -> [u8; AV_PING_LEN] {
        let payload = crypto::random::<AV_PING_LEN>();
        self.gs.av_ping.store(
            u64::from_be_bytes(payload),
            std::sync::atomic::Ordering::SeqCst,
        );
        payload
    }

    /// This session's A/V ping — what SETUP advertises and the media planes expect back.
    pub fn av_ping_payload(&self) -> [u8; AV_PING_LEN] {
        self.gs
            .av_ping
            .load(std::sync::atomic::Ordering::SeqCst)
            .to_be_bytes()
    }
}

/// Callback media threads invoke on a UDP send error: ends the whole session via
/// [`AppState::end_lost`], not just the noticing thread. Built by the RTSP PLAY handler.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub(crate) type OnSessionLost = Arc<dyn Fn() + Send + Sync>;

/// Bind the ENet control port iff at least one pairing exists. Crate-visible so mgmt
/// unpair can reach past the private `control` module. No-op unless `serve` armed the gate.
#[cfg(feature = "gamestream")]
pub(crate) fn sync_control(state: &Arc<AppState>) -> Result<()> {
    control::sync(state)
}

/// Native-only: no ENet port. Callers (mgmt unpair) stay uniform.
#[cfg(not(feature = "gamestream"))]
pub(crate) fn sync_control(_state: &Arc<AppState>) -> Result<()> {
    Ok(())
}

/// Bring the Moonlight listeners up ahead of nvhttp. The `_nvstream` advert is fatal on
/// failure, since Moonlight cannot find the host without it; `mdns = false` (`--no-mdns`)
/// skips it where multicast is dead. Hold the advert for as long as the plane serves.
#[cfg(feature = "gamestream")]
pub(crate) fn start(state: &Arc<AppState>, mdns: bool) -> Result<Option<crate::discovery::Advert>> {
    let advert = if mdns {
        Some(mdns::advertise(&state.host).context("mDNS advertise")?)
    } else {
        tracing::info!("GameStream mDNS advertisement disabled (--no-mdns / PUNKTFUNK_MDNS)");
        None
    };
    rtsp::spawn(state.clone()).context("start RTSP server")?;
    // ENet (`rusty_enet`, transpiled C) binds only while a pairing exists. Pairing is HTTPS
    // on nvhttp and never touches 47999; the port re-syncs when the first client pins,
    // before that client can `/launch`.
    state.gs.control_gate.enable();
    sync_control(state).context("start ENet control server")?;
    Ok(advert)
}

/// Where the paired-client allow-list persists across restarts.
fn paired_path() -> Option<std::path::PathBuf> {
    Some(pf_paths::config_dir().join("paired.json"))
}

/// Load persisted paired-client certificate DERs. Empty on first run, parse failure, or a
/// store a non-admin planted before the first elevated run.
pub(crate) fn load_paired() -> Vec<Vec<u8>> {
    let Some(path) = paired_path() else {
        return Vec::new();
    };
    if crate::planted::quarantine_planted_secret(&path) {
        return Vec::new();
    }
    let Ok(raw) = std::fs::read(&path) else {
        return Vec::new();
    };
    match serde_json::from_slice::<Vec<Vec<u8>>>(&raw) {
        Ok(v) => {
            tracing::info!(clients = v.len(), "loaded persisted pairings");
            v
        }
        Err(e) => {
            tracing::warn!(error = %e, "paired.json unreadable — starting unpaired");
            Vec::new()
        }
    }
}

/// Persist the paired-client allow-list after each successful pairing, through
/// [`pf_paths::replace_secret_file`]: a torn `paired.json` would lock out every client.
pub(crate) fn save_paired(paired: &[Vec<u8>]) {
    let Some(path) = paired_path() else { return };
    let written = serde_json::to_vec(paired)
        .map_err(std::io::Error::other)
        .and_then(|bytes| pf_paths::replace_secret_file(&path, &bytes));
    if let Err(e) = written {
        tracing::warn!(error = %e, "pairings not persisted");
    }
}

/// Operator-supplied per-client display labels, keyed by certificate fingerprint.
///
/// Sidecar to [`paired_path`], not a field inside it: `paired.json` is a bare
/// `Vec<Vec<u8>>` of DERs, and a label is not part of the trust decision — a
/// corrupt labels file must never lock anyone out.
///
/// Every moonlight-common-c client self-signs as `CN=NVIDIA GameStream Client`,
/// so the certificate carries no device identity; without a label, five paired
/// devices are five identical rows.
fn labels_path() -> Option<std::path::PathBuf> {
    Some(pf_paths::config_dir().join("client-labels.json"))
}

/// Serializes the read-modify-write in [`set_client_label`]. Two concurrent renames
/// would otherwise race on a whole-file rewrite and drop one of the two names.
static LABELS_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Fingerprint → label map. Empty on first run, unreadable file, or parse failure —
/// a label is cosmetic, so every failure degrades to "no names".
pub(crate) fn load_client_labels() -> std::collections::BTreeMap<String, String> {
    let Some(path) = labels_path() else {
        return Default::default();
    };
    let Ok(raw) = std::fs::read(&path) else {
        return Default::default();
    };
    serde_json::from_slice(&raw).unwrap_or_else(|e| {
        tracing::warn!(error = %e, "client-labels.json unreadable — listing clients without names");
        Default::default()
    })
}

/// Set (`Some`) or clear (`None`) one client's label, persisted atomically.
/// Fingerprints are lowercased so a rename and a later lookup agree.
pub(crate) fn set_client_label(fp_hex: &str, label: Option<&str>) -> Option<String> {
    let _guard = LABELS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fp = fp_hex.to_ascii_lowercase();
    let mut labels = load_client_labels();
    let stored = match label {
        Some(l) => {
            let clean = crate::native_pairing::sanitize_device_name(l, &fp);
            labels.insert(fp, clean.clone());
            Some(clean)
        }
        None => {
            labels.remove(&fp);
            None
        }
    };
    save_client_labels(&labels);
    stored
}

/// Drop labels whose fingerprints are no longer paired, so the file cannot grow
/// without bound and a re-pair of the same cert starts unnamed.
pub(crate) fn retain_client_labels(still_paired: &[Vec<u8>]) {
    use sha2::{Digest, Sha256};
    let _guard = LABELS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let live: std::collections::BTreeSet<String> = still_paired
        .iter()
        .map(|der| hex::encode(Sha256::digest(der)))
        .collect();
    let mut labels = load_client_labels();
    let before = labels.len();
    labels.retain(|fp, _| live.contains(fp));
    if labels.len() != before {
        save_client_labels(&labels);
    }
}

/// Persist the label map the way [`save_paired`] persists the allow-list.
fn save_client_labels(labels: &std::collections::BTreeMap<String, String>) {
    let Some(path) = labels_path() else { return };
    let written = serde_json::to_vec(labels)
        .map_err(std::io::Error::other)
        .and_then(|bytes| pf_paths::replace_secret_file(&path, &bytes));
    if let Err(e) = written {
        tracing::warn!(error = %e, "client labels not persisted");
    }
}

/// An [`AppState`] with an ephemeral GameStream identity, for this plane's tests.
#[cfg(all(test, feature = "gamestream"))]
pub(crate) fn test_state() -> Arc<AppState> {
    let host = crate::identity::Host {
        hostname: "t".into(),
        uniqueid: "id".into(),
        http_port: HTTP_PORT,
        https_port: HTTPS_PORT,
        os_chain: "linux".into(),
        os_name: "Linux".into(),
    };
    let identity = cert::ServerIdentity::ephemeral().expect("ephemeral identity");
    let stats = crate::stats_recorder::StatsRecorder::new(
        std::env::temp_dir().join(format!("pf-gs-stats-{}", std::process::id())),
    );
    Arc::new(AppState::new(host, stats, GsState::new(identity)))
}

#[cfg(all(test, feature = "gamestream"))]
mod end_tests {
    use std::sync::atomic::Ordering::SeqCst;

    /// A closed control stream and a failed send end the session as a native session's
    /// dropped connection does: its summary says `lost`, and the end is not a quit.
    #[test]
    fn a_lost_link_ends_the_session_as_lost() {
        let _registry = crate::session_status::tests::registry_lock();
        let (_row, life) = crate::session_status::tests::fake_compat();
        let st = super::test_state();
        st.streaming.store(true, SeqCst);
        st.end_lost("control stream disconnected");
        assert!(!st.streaming.load(SeqCst));
        let lost = Some(crate::events::SessionEndReason::Lost);
        assert_eq!(life.reason(), lost);
        assert!(!st.quit.load(SeqCst), "a drop, not a quit");
    }
}

#[cfg(all(test, feature = "gamestream"))]
mod av_ping_tests {
    use super::{ping_matches, AV_PING_LEN};

    const P: [u8; AV_PING_LEN] = [0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];

    /// The wire reference does not pin ASCII vs raw, and the modern form wraps the
    /// payload with a sequence number. Every shape those unknowns allow must match.
    #[test]
    fn both_encodings_match_with_or_without_a_trailing_sequence() {
        let hex = b"0011223344556677";
        let raw = &P[..];
        assert!(ping_matches(hex, &P), "ASCII hex, exactly");
        assert!(ping_matches(raw, &P), "decoded bytes, exactly");
        assert!(
            ping_matches(&[&hex[..], &[0, 0, 0, 1]].concat(), &P),
            "hex + seq"
        );
        assert!(
            ping_matches(&[raw, &[0, 0, 0, 1]].concat(), &P),
            "raw + seq"
        );
    }

    #[test]
    fn anything_else_does_not_match() {
        assert!(!ping_matches(b"", &P), "empty");
        assert!(!ping_matches(b"PING", &P), "the legacy fixed ping");
        assert!(!ping_matches(b"001122334455667", &P), "one hex char short");
        assert!(!ping_matches(&P[..7], &P), "one raw byte short");
        assert!(
            !ping_matches(b"0011223344556678", &P),
            "last hex char wrong"
        );
        let mut near = P;
        near[7] ^= 1;
        assert!(!ping_matches(&near, &P), "last raw byte wrong");
        // Another session's ping does not match.
        assert!(!ping_matches(b"0011223344556677", &[0xAB; AV_PING_LEN]));
    }

    #[test]
    fn a_full_buffer_drops_the_packet_but_a_gone_client_stays_fatal() {
        use super::is_buffer_full;
        use std::io::{Error, ErrorKind};
        assert!(is_buffer_full(&Error::from(ErrorKind::WouldBlock)));
        #[cfg(windows)]
        assert!(is_buffer_full(&Error::from_raw_os_error(10055)));
        for k in [ErrorKind::ConnectionRefused, ErrorKind::ConnectionReset] {
            assert!(
                !is_buffer_full(&Error::from(k)),
                "{k:?} must end the session"
            );
        }
    }

    #[test]
    fn a_lost_datagram_is_not_a_dead_socket() {
        use super::is_dropped_datagram;
        use std::io::{Error, ErrorKind};
        assert!(is_dropped_datagram(&ErrorKind::ConnectionReset.into()));
        assert!(is_dropped_datagram(&ErrorKind::ConnectionRefused.into()));
        assert!(!is_dropped_datagram(&ErrorKind::TimedOut.into()));
        assert!(!is_dropped_datagram(&ErrorKind::WouldBlock.into()));
        // WSAEMSGSIZE and WSAENETRESET.
        for code in [10040, 10052] {
            assert_eq!(
                is_dropped_datagram(&Error::from_raw_os_error(code)),
                cfg!(windows)
            );
        }
    }

    /// A datagram larger than the probe buffer, which Windows fails the read on, does not end
    /// the wait: the ping behind it is learned.
    #[test]
    fn an_oversize_datagram_does_not_end_the_wait() {
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let to = sock.local_addr().unwrap();
        let other = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let client = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        other.send_to(&[0u8; 300], to).unwrap();
        client.send_to(&P, to).unwrap();
        let learned = super::learn_client_endpoint(&sock, "t", Some(to.ip()), &P).unwrap();
        assert_eq!(learned, client.local_addr().unwrap());
    }
}

#[cfg(test)]
mod route_tests {
    use super::launch_compositor;
    use crate::vdisplay::Compositor::{Gamescope, Hyprland, Kwin};

    /// A game the dedicated policy sends to its own gamescope takes that gamescope's HDR
    /// verdict; Moonlight's Desktop stays on the live KWin session.
    #[test]
    fn a_dedicated_launch_leaves_the_live_desktop() {
        let kwin = || Some(Kwin);
        assert_eq!(
            launch_compositor(None, false, || false, kwin),
            Some((Kwin, false))
        );
        assert_eq!(
            launch_compositor(None, false, || true, kwin),
            Some((Gamescope, true))
        );
        // `PUNKTFUNK_COMPOSITOR` outranks the policy; `detect()` then answers the pin.
        assert_eq!(
            launch_compositor(None, true, || true, kwin),
            Some((Kwin, false))
        );
        // The entry's own compositor outranks both, and never asks the policy.
        let unasked = || -> bool { unreachable!("a pinned entry routes by its pin") };
        assert_eq!(
            launch_compositor(Some(Gamescope), false, unasked, kwin),
            Some((Gamescope, false))
        );
        assert_eq!(
            launch_compositor(Some(Hyprland), true, unasked, kwin),
            Some((Hyprland, false))
        );
        assert_eq!(launch_compositor(None, false, || false, || None), None);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn secrets_are_written_owner_only() {
        let dir = std::env::temp_dir().join(format!("pf-secret-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        pf_paths::create_private_dir(&dir).expect("create private dir");
        let dmode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dmode, 0o700, "config dir must be owner-only (0700)");

        let key = dir.join("key.pem");
        pf_paths::write_secret_file(&key, b"-----BEGIN PRIVATE KEY-----\n...")
            .expect("write secret");
        let fmode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
        assert_eq!(fmode, 0o600, "private key must be owner-only (0600)");

        // Overwrite must keep 0600 (unlink, then create-new at 0600).
        pf_paths::write_secret_file(&key, b"new contents").expect("rewrite secret");
        let fmode = std::fs::metadata(&key).unwrap().permissions().mode() & 0o777;
        assert_eq!(fmode, 0o600);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
