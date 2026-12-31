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
#[cfg(feature = "gamestream")]
mod wide_count;

#[cfg(feature = "gamestream")]
use crate::inject::pad_kind::{resolve_gamepad, steam_forced};
use crate::vdisplay::AppKind;
#[cfg(feature = "gamestream")]
use anyhow::Context;
use anyhow::Result;
use punktfunk_core::config::GamepadPref;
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

/// How often the wait for a ping asks whether its session ended.
#[cfg(feature = "gamestream")]
const AV_PING_POLL: std::time::Duration = std::time::Duration::from_millis(100);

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
/// ends the wait. So does the session's end: an `Err` within [`AV_PING_POLL`] of `stopped`
/// answering true, since `/resume` waits 2 s for the thread to go.
#[cfg(feature = "gamestream")]
pub fn learn_client_endpoint_until(
    sock: &UdpSocket,
    label: &str,
    owner_ip: Option<IpAddr>,
    expect: &[u8; AV_PING_LEN],
    stopped: impl Fn() -> bool,
) -> Result<std::net::SocketAddr> {
    use std::io::ErrorKind::{TimedOut, WouldBlock};
    let start = std::time::Instant::now();
    let deadline = start + AV_PING_TIMEOUT;
    let mut probe = [0u8; 256];
    // First unverified owner datagram, copied because `probe` is overwritten by later reads.
    let mut fallback: Option<(std::net::SocketAddr, Vec<u8>)> = None;
    let mut grace = deadline;
    loop {
        anyhow::ensure!(
            !stopped(),
            "{label}: the session ended before its client's ping"
        );
        let remaining = grace.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        sock.set_read_timeout(Some(remaining.min(AV_PING_POLL)))?;
        let (n, src) = match sock.recv_from(&mut probe) {
            Ok(got) => got,
            Err(e) if is_dropped_datagram(&e) => continue,
            // One poll ran out, not the wait.
            Err(e) if matches!(e.kind(), WouldBlock | TimedOut) => continue,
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

/// Whether some catalog entry's launch can be HDR on a device with its own screen: the 10-bit
/// codec bits in serverinfo, which Moonlight needs before it asks for HDR at all. Each launch's
/// own answer is [`launch_hdr_capable`], rechecked at RTSP.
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
    let hdr = apps::hdr_by_entry(&apps::catalog(), None, encoder).any(|hdr| hdr);
    *last = Some((std::time::Instant::now(), hdr));
    hdr
}

/// The connector of the monitor a launch by `device` mirrors, for [`launch_hdr_capable`]. Asked on
/// macOS alone: elsewhere the capture answers for a mirrored monitor.
#[cfg(feature = "gamestream")]
fn mirrored_by(device: Option<[u8; 32]>) -> Option<String> {
    #[cfg(target_os = "macos")]
    return crate::vdisplay::resolve_screen(device, None)
        .target
        .into_monitor();
    #[cfg(not(target_os = "macos"))]
    {
        let _ = device;
        None
    }
}

/// The resolution a launch by the device `fp` (hex) encodes on: on Windows the GPU of the
/// monitor it mirrors, else the box GPU.
#[cfg(feature = "gamestream")]
fn encoder_for(fp: Option<&str>) -> std::sync::Arc<crate::encode::Resolved> {
    #[cfg(windows)]
    return crate::windows::idd::encoder_on(&crate::vdisplay::screen_target(fp, false).0);
    #[cfg(not(windows))]
    {
        let _ = fp;
        crate::encode::resolve()
    }
}

/// 30 s: one route check per half minute of polling; a policy change shows within that.
#[cfg(feature = "gamestream")]
const HDR_ADVERT_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Whether a GameStream launch can deliver HDR (10-bit BT.2020 PQ). `pin` is the entry's
/// own compositor; `launch` is what it starts, `None` for no command, which its gamescope
/// route reads; `hdr_off` is whether this host switches HDR off for its game
/// ([`apps::AppEntry::hdr_off`]); `mirrored` is the connector of the monitor it streams, `None`
/// for a screen of its own. Gates the entry's `IsHdrSupported`. The ANNOUNCE asks the same rule
/// ([`crate::session_plan::colour`]) again, for the codec the client chose.
///
/// Windows: the IDD capturer can enable PQ on the virtual display. Linux: a virtual output asks
/// about the compositor and gamescope route this launch opens; a portal session claims yes,
/// because its live monitor is asked at ANNOUNCE. macOS: a launch that mirrors a monitor also
/// needs that monitor in HDR.
pub fn launch_hdr_capable(
    pin: Option<crate::vdisplay::Compositor>,
    launch: Option<AppKind>,
    hdr_off: bool,
    mirrored: Option<&str>,
    encoder: &crate::encode::Resolved,
) -> bool {
    let source = || colour_source(pin, launch, mirrored.map(str::to_owned));
    crate::session_plan::colour(&colour_facts(true, hdr_off), source, None, encoder).hdr
}

/// What a Moonlight client says about its colour, with `hdr_asked` its `dynamicRangeMode` and
/// `game_hdr_off` as [`launch_hdr_capable`] takes it.
fn colour_facts(hdr_asked: bool, game_hdr_off: bool) -> crate::session_plan::ColourFacts {
    crate::session_plan::ColourFacts {
        hdr_asked,
        // The protocol names no depth. A client that asks for HDR decodes 10 bits, so its SDR
        // may have them too.
        ten_bit_client: hdr_asked,
        game_hdr_off,
        sdr10_widen: hdr_asked.then(|| pf_host_config::row_bool("PUNKTFUNK_10BIT_SDR_WIDEN")),
        // The ANNOUNCE fits the stream to a display it shares or goes back to, or refuses it.
        lit: None,
        joins: false,
        shared: None,
        // Moonlight never rebuilds its decoder, so the stream keeps its display's range.
        content_hdr: None,
        // The client chooses its codec from serverinfo, before the launch picks a GPU.
        advertised: true,
        gpu_picked: false,
        // The ANNOUNCE names both. 4:4:4 is asked of PyroWave alone, whose HDR and depth stay the
        // same under it.
        asks_444: false,
        size: None,
    }
}

/// The colour of a PyroWave client's 4:4:4 ask, at the `size` its ANNOUNCE names or `None` for
/// the advert. HDR does not change the chroma, so none is asked.
#[cfg(feature = "gamestream")]
fn pyrowave_444(
    size: Option<(u32, u32)>,
    encoder: &crate::encode::Resolved,
) -> crate::session_plan::Colour {
    let facts = crate::session_plan::ColourFacts {
        asks_444: true,
        size,
        ..colour_facts(false, false)
    };
    let source = || colour_source(None, None, None);
    let codec = Some(crate::encode::Codec::PyroWave);
    crate::session_plan::colour(&facts, source, codec, encoder)
}

/// [`colour_facts`] of a launch that shares the display of `owner`, which its own app does not
/// light. A capture they share is the ceiling of its depth.
#[cfg(any(feature = "gamestream", test))]
fn joined_facts(
    hdr_asked: bool,
    owner: &crate::vdisplay::admission::LiveDisplay,
) -> crate::session_plan::ColourFacts {
    crate::session_plan::ColourFacts {
        lit: Some(owner.hdr),
        joins: true,
        shared: owner.format,
        ..colour_facts(hdr_asked, false)
    }
}

/// The depth of an SDR stream off the display of `owner`, by the rule a stream of its own takes.
#[cfg(feature = "gamestream")]
fn joined_sdr_depth(
    hdr_asked: bool,
    owner: &crate::vdisplay::admission::LiveDisplay,
    codec: crate::encode::Codec,
    encoder: &crate::encode::Resolved,
) -> u8 {
    let source = || crate::session_plan::ColourSource {
        kind: source_kind(),
        compositor: owner.compositor,
        gamescope_route: owner.route.clone(),
        mirrored: None,
    };
    let facts = joined_facts(hdr_asked, owner);
    crate::session_plan::colour(&facts, source, Some(codec), encoder).sdr_bit_depth
}

/// Whether this plane captures the desktop portal's monitor or a compositor's display.
fn source_kind() -> crate::session_plan::SourceKind {
    let portal = cfg!(target_os = "linux")
        && pf_host_config::config().video_source.as_deref() == Some("portal");
    if portal {
        crate::session_plan::SourceKind::Portal
    } else {
        crate::session_plan::SourceKind::Display
    }
}

/// What a launch captures, with `pin` and `launch` as [`launch_hdr_capable`] takes them.
fn colour_source(
    pin: Option<crate::vdisplay::Compositor>,
    launch: Option<AppKind>,
    mirrored: Option<String>,
) -> crate::session_plan::ColourSource {
    let kind = source_kind();
    let (compositor, gamescope_route) = (kind == crate::session_plan::SourceKind::Display)
        .then(|| launch_source(pin, launch))
        .flatten()
        .unzip();
    crate::session_plan::ColourSource {
        kind,
        compositor,
        gamescope_route: gamescope_route.flatten(),
        mirrored,
    }
}

/// The compositor and gamescope route a launch opens its display on, with `pin` and `launch`
/// as [`launch_hdr_capable`] takes them. The route `stream::gs_route` opens.
#[cfg(target_os = "linux")]
pub(crate) fn launch_route(
    pin: Option<crate::vdisplay::Compositor>,
    launch: Option<AppKind>,
) -> Option<(
    crate::vdisplay::Compositor,
    Option<crate::vdisplay::GamescopeRoute>,
)> {
    let operator_pin = pf_host_config::config().compositor.is_some();
    let (c, dedicated) = launch_compositor(
        pin,
        operator_pin,
        // Host policy only, as `stream::open_gs_virtual_source` asks it.
        || crate::vdisplay::wants_dedicated_game_session(launch.is_some(), None, false),
        || crate::vdisplay::detect().ok(),
    )?;
    let own = crate::vdisplay::OwnGamescope::of(dedicated, launch);
    let own = crate::compositor_route::own_granted(own, operator_pin, true);
    Some((c, crate::vdisplay::resolve_gamescope_route(c, own)))
}

/// The compositor of [`launch_route`], and the gamescope route the launch's capture reads there.
/// Windows and macOS have one display backend each, which [`crate::vdisplay::to_probe`] names.
fn launch_source(
    pin: Option<crate::vdisplay::Compositor>,
    launch: Option<AppKind>,
) -> Option<(
    crate::vdisplay::Compositor,
    Option<crate::vdisplay::GamescopeRoute>,
)> {
    #[cfg(target_os = "linux")]
    {
        let (c, route) = launch_route(pin, launch)?;
        let mirrors = crate::vdisplay::mirrors_pinned();
        let captured = crate::vdisplay::GamescopeRoute::captured(route.as_ref(), mirrors);
        Some((c, captured))
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (pin, launch);
        Some((crate::vdisplay::to_probe().ok()?, None))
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
    /// The controller its game's override names, which every pad of the session is; `Auto` names
    /// none. Kept here so a resume, which names no game, keeps it too.
    pub gamepad: GamepadPref,
}

/// What the session's pads are built as, as this host resolves it.
#[cfg(feature = "gamestream")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SessionKind {
    /// A pad's kind until its client declares one.
    pub(crate) kind: GamepadPref,
    /// Every pad is a `kind`, whatever its client declares.
    pub(crate) pinned: bool,
}

#[cfg(feature = "gamestream")]
impl SessionKind {
    /// Of a session whose game names the controller `named`, `Auto` where it names none: then a
    /// pad is the host's default until its client declares it.
    pub(crate) fn of_game(named: GamepadPref) -> SessionKind {
        SessionKind {
            kind: resolve_gamepad(named, steam_forced()),
            pinned: named != GamepadPref::Auto,
        }
    }

    /// Whether some pad of the session can take a touch or motion. `builds` is the kind this host
    /// builds for a declared one. Every pad with a touchpad has motion sensors too, so the
    /// kind's motion answers for both.
    pub(crate) fn takes_touch_or_motion(self, builds: impl Fn(GamepadPref) -> GamepadPref) -> bool {
        self.kind.has_motion()
            || (!self.pinned && gamepad::declarable_kinds().any(|k| builds(k).has_motion()))
    }
}

/// The compat plane's media threads, by handle, and what one session's video and audio threads
/// share. PLAY tracks what it starts, and the video thread, on its clone, the threads that send
/// for it. A wait reaps the finished and says how many still run. A panic finishes a handle as
/// a return does.
#[cfg(feature = "gamestream")]
#[derive(Clone, Default)]
pub struct MediaThreads {
    threads: Arc<std::sync::Mutex<Vec<std::thread::JoinHandle<()>>>>,
    audio: Arc<std::sync::Mutex<audio::SessionAudio>>,
}

#[cfg(feature = "gamestream")]
impl MediaThreads {
    /// Fresh audio handles for the session whose video starts now. PLAY starts its audio next.
    pub fn new_session_audio(&self) -> audio::SessionAudio {
        let fresh = audio::SessionAudio::default();
        *self.audio.lock().unwrap_or_else(|e| e.into_inner()) = fresh.clone();
        fresh
    }

    /// The audio handles of the session whose video started last.
    pub fn session_audio(&self) -> audio::SessionAudio {
        self.audio.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn track(&self, thread: std::thread::JoinHandle<()>) {
        self.threads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(thread);
    }

    /// Wait up to `grace` for every tracked thread, polling every 20 ms. Returns how many
    /// still run; those stay tracked for the next wait.
    pub async fn wait_idle(&self, grace: std::time::Duration) -> usize {
        let deadline = std::time::Instant::now() + grace;
        loop {
            let live = self.reap();
            if live == 0 || std::time::Instant::now() >= deadline {
                return live;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// Join the finished threads; the count left running.
    fn reap(&self) -> usize {
        let mut threads = self.threads.lock().unwrap_or_else(|e| e.into_inner());
        let (done, live): (Vec<_>, Vec<_>) = std::mem::take(&mut *threads)
            .into_iter()
            .partition(|t| t.is_finished());
        for thread in done {
            let _ = thread.join();
        }
        *threads = live;
        threads.len()
    }
}

/// One Moonlight session's state, its end, and the host facts the plane reads. The management
/// API reads it too. A native-only build keeps the pairing list and the idle session flags, so
/// it can list and revoke pairings and answer `/status`; the rest needs the `gamestream` feature.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub struct GsState {
    /// Paired client certificate DERs. Unconditional so a native-only build can still list
    /// and revoke pairings made by a GameStream-featured build sharing the config dir.
    pub paired: std::sync::Mutex<Vec<Vec<u8>>>,
    /// Set by `/launch`, consumed by RTSP/media.
    pub launch: std::sync::Mutex<Option<LaunchSession>>,
    /// Video thread running, and its keep-running flag.
    pub streaming: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Deliberate end (compat-plane stand-in for native `QUIT_CODE`; RTSP has none).
    ///
    /// Set by [`GsState::quit_session`] and by a deliberate end of the stream's
    /// [`Lifecycle`](crate::lifecycle::Lifecycle): `/cancel`, management stop, the launched
    /// game exiting, among others. An ENet vanish leaves it clear. Virtual-display linger and
    /// end-game policy both read it. Cleared by `/launch`.
    pub quit: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Audio thread running, and its keep-running flag.
    pub audio_streaming: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The media threads PLAY started. `/resume` and the next `/launch` wait on them, so the old
    /// capturer-pool and lease teardown finish before a successor starts; the flags cannot
    /// say once `end_session` has lowered them.
    #[cfg(feature = "gamestream")]
    pub media: MediaThreads,
    /// Client IDR / reference-frame invalidation request. Video thread forces a keyframe and clears it.
    pub force_idr: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Client 0x0301 lost-frame range. Video thread drains it into `Encoder::invalidate_ref_frames`,
    /// falling back to a full IDR when the encoder cannot invalidate. `None` = nothing pending.
    pub rfi_range: std::sync::Arc<std::sync::Mutex<Option<(i64, i64)>>>,
    /// Cumulative `0x0201` loss-stats from GameStream's control stream. The video thread's
    /// 1 Hz step reads window deltas.
    pub loss_stats: std::sync::Arc<GsLossStats>,
    /// This session's input tallies, bumped by GameStream's control stream and read by the
    /// summary. One session at a time on this plane, so the video thread clears them at
    /// stream start — without that, `session.ended` would report zeros nobody counted.
    pub counters: Arc<crate::session_status::SessionCounters>,
    /// Persistent audio capturer. Reused while it still fits the session (drained so no stale
    /// audio is sent); dropped and reopened otherwise ([`crate::audio::take_parked_capture`]).
    pub audio_cap: std::sync::Arc<std::sync::Mutex<Option<Box<dyn crate::audio::AudioCapturer>>>>,
    /// This machine as serverinfo and mDNS advertise it, detected once by `serve`.
    #[cfg(feature = "gamestream")]
    pub host: crate::identity::Host,
    /// Shared streaming-stats recorder, the same `Arc` the native plane and mgmt hold.
    #[cfg(feature = "gamestream")]
    pub stats: Arc<crate::stats_recorder::StatsRecorder>,
    /// Per-client access grants, keyed by certificate fingerprint hex. Same registry as the
    /// native trust store. Set once by `serve`; if unset, every paired peer is ungoverned.
    #[cfg(feature = "gamestream")]
    pub access: std::sync::OnceLock<Arc<crate::native_pairing::NativePairing>>,
    /// The host's session limit, the pool the native plane takes its slots from. Set once by
    /// `serve`; if unset, nothing limits this plane.
    #[cfg(feature = "gamestream")]
    pub slots: std::sync::OnceLock<Arc<tokio::sync::Semaphore>>,
    /// The people on this box, the `Arc` the management API holds. Set once by `serve`.
    #[cfg(feature = "gamestream")]
    pub profiles: std::sync::OnceLock<Arc<crate::profiles::Profiles>>,
    /// GameStream RSA-2048 identity. Moonlight pins it; pairing hashes bind its X.509 bytes.
    /// Native planes present `crate::identity` instead.
    #[cfg(feature = "gamestream")]
    pub identity: cert::ServerIdentity,
    #[cfg(feature = "gamestream")]
    pub pairing: pairing::Pairing,
    /// Bound only while `paired` is non-empty. See [`sync_control`].
    #[cfg(feature = "gamestream")]
    pub(crate) control_gate: control::Gate,
    /// This session's A/V ping payload, minted by `/launch` and `/resume`. Not in
    /// [`LaunchSession`]: the client does not supply it, and resume re-mints while that
    /// struct's keys may not. See [`learn_client_endpoint_until`].
    #[cfg(feature = "gamestream")]
    pub av_ping: std::sync::atomic::AtomicU64,
    /// RTSP ANNOUNCE video config, consumed on PLAY.
    #[cfg(feature = "gamestream")]
    pub stream: std::sync::Mutex<Option<stream::StreamConfig>>,
    /// RTSP ANNOUNCE audio parameters. Defaults to stereo when the client never ANNOUNCEs them.
    #[cfg(feature = "gamestream")]
    pub audio_params: std::sync::Mutex<audio::AudioParams>,
    /// The display's admission stop flag: raised when another client steals it.
    /// Read by [`GsState::end_if_preempted`].
    #[cfg(feature = "gamestream")]
    pub preempted: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Mastering metadata of the frames the video thread encodes, `None` while they are SDR.
    /// [`control`] tells the client each change (`0x010e`).
    #[cfg(feature = "gamestream")]
    pub video_hdr: VideoHdr,
    /// The running video source's poke, which ends the stream loop's tick wait. [`control`]
    /// fires it on a recovery ask, so the ask goes out at once. `None` without a stream.
    #[cfg(feature = "gamestream")]
    pub video_poke: crate::capture::PokeSlot,
    /// Persistent screen capturer, reused across streams. A stream whose reuse keys
    /// ([`stream::PooledCapturer`], HDR among them) differ drops it and opens a fresh session.
    #[cfg(feature = "gamestream")]
    pub video_cap: stream::CapturerSlot,
    /// The native session this launch shares a screen with, set by every `/launch`.
    #[cfg(feature = "gamestream")]
    pub joined: std::sync::Mutex<Option<GsJoin>>,
    /// This launch's row in the display table, from `/launch` until PLAY hands it to the
    /// stream: a native connect in between conflicts with it. The session's end drops it.
    pub hold: std::sync::Mutex<Option<crate::vdisplay::admission::Reservation>>,
    /// This session's slot of the host's limit, set with `launch`. The session's end drops it,
    /// and so does a launch or resume that streams nothing.
    #[cfg(feature = "gamestream")]
    pub slot: std::sync::Mutex<Option<SessionSlot>>,
}

/// One slot of the host's session limit, free again once its last clone drops.
#[cfg(feature = "gamestream")]
pub type SessionSlot = Arc<tokio::sync::OwnedSemaphorePermit>;

/// `mode_conflict: join` onto a native session: the owner's mode and display.
#[cfg(feature = "gamestream")]
pub type GsJoin = ((u32, u32, u32), crate::vdisplay::admission::LiveDisplay);

impl GsState {
    /// No session yet. The paired allow-list is loaded from disk; `host` and `stats` are the
    /// facts `serve` hands both planes.
    pub fn new(
        #[cfg(feature = "gamestream")] identity: cert::ServerIdentity,
        #[cfg(feature = "gamestream")] host: crate::identity::Host,
        #[cfg(feature = "gamestream")] stats: Arc<crate::stats_recorder::StatsRecorder>,
    ) -> GsState {
        GsState {
            paired: std::sync::Mutex::new(load_paired()),
            launch: std::sync::Mutex::new(None),
            streaming: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            quit: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            audio_streaming: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            force_idr: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            rfi_range: std::sync::Arc::new(std::sync::Mutex::new(None)),
            loss_stats: std::sync::Arc::new(GsLossStats::default()),
            counters: Arc::new(crate::session_status::SessionCounters::default()),
            #[cfg(feature = "gamestream")]
            media: MediaThreads::default(),
            audio_cap: std::sync::Arc::new(std::sync::Mutex::new(None)),
            #[cfg(feature = "gamestream")]
            host,
            #[cfg(feature = "gamestream")]
            stats,
            #[cfg(feature = "gamestream")]
            access: std::sync::OnceLock::new(),
            #[cfg(feature = "gamestream")]
            slots: std::sync::OnceLock::new(),
            #[cfg(feature = "gamestream")]
            profiles: std::sync::OnceLock::new(),
            #[cfg(feature = "gamestream")]
            identity,
            #[cfg(feature = "gamestream")]
            pairing: pairing::Pairing::new(),
            #[cfg(feature = "gamestream")]
            control_gate: control::Gate::new(),
            #[cfg(feature = "gamestream")]
            av_ping: std::sync::atomic::AtomicU64::new(0),
            #[cfg(feature = "gamestream")]
            stream: std::sync::Mutex::new(None),
            #[cfg(feature = "gamestream")]
            audio_params: std::sync::Mutex::new(audio::AudioParams::default()),
            #[cfg(feature = "gamestream")]
            preempted: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            #[cfg(feature = "gamestream")]
            video_hdr: VideoHdr::default(),
            #[cfg(feature = "gamestream")]
            video_poke: Default::default(),
            #[cfg(feature = "gamestream")]
            video_cap: std::sync::Arc::new(std::sync::Mutex::new(None)),
            #[cfg(feature = "gamestream")]
            joined: std::sync::Mutex::new(None),
            hold: std::sync::Mutex::new(None),
            #[cfg(feature = "gamestream")]
            slot: std::sync::Mutex::new(None),
        }
    }

    /// Stop both media threads and clear the launch, its hold on the display, its session slot
    /// and the negotiated stream config. Idempotent.
    ///
    /// Anything less leaves a stale session: a lingering `launch` 503-blocks another
    /// client's `/launch` under `mode_conflict = reject`, and `streaming = true` makes a
    /// reconnect's PLAY take the "already running" branch while old threads still stream
    /// at the vanished endpoint. Returns whether video was live.
    pub(crate) fn end_session(&self, reason: &str) -> bool {
        use std::sync::atomic::Ordering;
        let was_streaming = self.streaming.swap(false, Ordering::SeqCst);
        let was_audio = self.audio_streaming.swap(false, Ordering::SeqCst);
        let had_launch = self
            .launch
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .is_some();
        #[cfg(feature = "gamestream")]
        self.stream.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.hold.lock().unwrap_or_else(|e| e.into_inner()).take();
        #[cfg(feature = "gamestream")]
        self.slot.lock().unwrap_or_else(|e| e.into_inner()).take();
        if was_streaming || was_audio || had_launch {
            tracing::info!(
                reason,
                was_streaming,
                was_audio,
                had_launch,
                "gamestream: session ended"
            );
        }
        was_streaming
    }

    /// The slot a launch or resume streams on: the live session's, else a free one. `None` on a
    /// full host. A request can't wait for one as a native dial does.
    #[cfg(feature = "gamestream")]
    pub(crate) fn session_slot(&self) -> Option<SessionSlot> {
        let held = self.slot.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let slots = self.slots.get_or_init(|| crate::session_slots::pool(0));
        held.or_else(|| slots.clone().try_acquire_owned().ok().map(Arc::new))
    }

    /// Mark the end deliberate, then tear down. Used by `/cancel`, management stop, and
    /// game exit. See [`GsState::quit`].
    pub(crate) fn quit_session(&self, reason: &str) -> bool {
        self.quit.store(true, std::sync::atomic::Ordering::SeqCst);
        self.end_session(reason)
    }

    /// End the session if another client stole its display since the last call. A steal is
    /// a drop, not a quit: the display lingers for the stealer, as a native victim's does.
    /// The summary says `stolen`, as a native victim's does.
    #[cfg(feature = "gamestream")]
    pub(crate) fn end_if_preempted(&self) -> bool {
        if !self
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
    #[cfg(feature = "gamestream")]
    pub(crate) fn end_lost(&self, why: &str) {
        let lost = crate::events::SessionEndReason::Lost;
        crate::session_status::end_on(crate::events::Plane::Gamestream, lost);
        self.end_session(why);
    }

    /// Mint a fresh A/V ping for `/launch` or `/resume`. Must run before the client's RTSP SETUP.
    #[cfg(feature = "gamestream")]
    pub fn mint_av_ping(&self) -> [u8; AV_PING_LEN] {
        let payload = crypto::random::<AV_PING_LEN>();
        self.av_ping.store(
            u64::from_be_bytes(payload),
            std::sync::atomic::Ordering::SeqCst,
        );
        payload
    }

    /// This session's A/V ping — what SETUP advertises and the media planes expect back.
    #[cfg(feature = "gamestream")]
    pub fn av_ping_payload(&self) -> [u8; AV_PING_LEN] {
        self.av_ping
            .load(std::sync::atomic::Ordering::SeqCst)
            .to_be_bytes()
    }
}

/// Callback media threads invoke on a UDP send error: ends the whole session via
/// [`GsState::end_lost`], not just the noticing thread. Built by the RTSP PLAY handler.
#[cfg_attr(not(feature = "gamestream"), allow(dead_code, reason = "compat plane"))]
pub(crate) type OnSessionLost = Arc<dyn Fn() + Send + Sync>;

/// Bind the ENet control port iff at least one pairing exists. Crate-visible so mgmt
/// unpair can reach past the private `control` module. No-op unless `serve` armed the gate.
#[cfg(feature = "gamestream")]
pub(crate) fn sync_control(state: &Arc<GsState>) -> Result<()> {
    control::sync(state)
}

/// Native-only: no ENet port. Callers (mgmt unpair) stay uniform.
#[cfg(not(feature = "gamestream"))]
pub(crate) fn sync_control(_state: &Arc<GsState>) -> Result<()> {
    Ok(())
}

/// Bring the Moonlight listeners up ahead of nvhttp. The `_nvstream` advert is fatal on
/// failure, since Moonlight cannot find the host without it; `mdns = false` (`--no-mdns`)
/// skips it where multicast is dead. Hold the advert for as long as the plane serves.
#[cfg(feature = "gamestream")]
pub(crate) fn start(state: &Arc<GsState>, mdns: bool) -> Result<Option<crate::discovery::Advert>> {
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
    state.control_gate.enable();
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

/// A [`GsState`] with no session and an ephemeral GameStream identity, for tests.
#[cfg(test)]
pub(crate) fn test_state() -> Arc<GsState> {
    Arc::new(GsState::new(
        #[cfg(feature = "gamestream")]
        cert::ServerIdentity::ephemeral().expect("ephemeral identity"),
        #[cfg(feature = "gamestream")]
        crate::identity::Host {
            hostname: "t".into(),
            uniqueid: "id".into(),
            http_port: HTTP_PORT,
            https_port: HTTPS_PORT,
            os_chain: "linux".into(),
            os_name: "Linux".into(),
        },
        #[cfg(feature = "gamestream")]
        crate::stats_recorder::StatsRecorder::new(
            std::env::temp_dir().join(format!("pf-gs-stats-{}", std::process::id())),
        ),
    ))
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
        let learned =
            super::learn_client_endpoint_until(&sock, "t", Some(to.ip()), &P, || false).unwrap();
        assert_eq!(learned, client.local_addr().unwrap());
    }

    /// An ended session's thread that still waits for its client's ping lets go of its port
    /// inside the 2 s `/resume` gives it, so the next session's thread can bind it.
    #[tokio::test]
    async fn an_ended_session_frees_the_port_it_waits_on() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let port = sock.local_addr().unwrap();
        let running = std::sync::Arc::new(AtomicBool::new(true));
        let flag = running.clone();
        let media = super::MediaThreads::default();
        media.track(std::thread::spawn(move || {
            let _ = super::learn_client_endpoint_until(&sock, "t", None, &P, || !flag.load(SeqCst));
        }));
        running.store(false, SeqCst);
        let still_running = media.wait_idle(std::time::Duration::from_secs(2)).await;
        assert_eq!(still_running, 0);
        assert!(std::net::UdpSocket::bind(port).is_ok());
    }
}

#[cfg(test)]
mod colour_tests {
    use crate::encode::Codec::{self, Av1, H264, H265};
    use crate::session_plan::tests::FakeHost;
    use crate::session_plan::{colour_with, ColourSource, NoHdr, Sdr10, SourceKind};

    /// A host that can do everything, 10-bit SDR included.
    const HOST: FakeHost = FakeHost {
        ten_bit: true,
        display_hdr: true,
        sdr10: Sdr10 {
            source: true,
            chain_ok: true,
        },
        backs_advert: true,
        encodes_10bit: (true, true),
        monitor: None,
        chroma_444: true,
        ingests_444: true,
        encodes_444: (true, true),
        pyrowave_fits_444: true,
    };

    fn source(kind: SourceKind) -> ColourSource {
        ColourSource {
            kind,
            compositor: None,
            gamescope_route: None,
            mirrored: None,
        }
    }

    /// The host and source of a Moonlight HDR ask, what its launch is advertised, the gate that
    /// turns each codec into SDR, and the depth of that SDR: 10 bits from a display that has
    /// them, 8 from the portal and for H.264. The portal's live monitor is asked for a 10-bit
    /// codec alone: an advert and an H.264 stream answer without it.
    #[test]
    fn a_moonlight_hdr_ask_ends_at_the_first_closed_gate() {
        use NoHdr::{Launch, Monitor, MonitorLatched};
        use SourceKind::{Display, Portal};
        let codec = Some(NoHdr::Codec);
        let portal = |hdr, latched| FakeHost {
            // A portal session never asks the compositor's display.
            display_hdr: false,
            monitor: Some((hdr, latched)),
            ..HOST
        };
        let rows = [
            ("HDR display", HOST, Display, true, None, 10),
            (
                "SDR display (KWin, Mutter)",
                FakeHost {
                    display_hdr: false,
                    ..HOST
                },
                Display,
                false,
                Some(Launch),
                10,
            ),
            (
                "host switch off",
                FakeHost {
                    ten_bit: false,
                    ..HOST
                },
                Display,
                false,
                Some(Launch),
                8,
            ),
            (
                "8-bit encoder",
                FakeHost {
                    backs_advert: false,
                    encodes_10bit: (false, false),
                    ..HOST
                },
                Display,
                false,
                Some(Launch),
                8,
            ),
            (
                "Windows, 8-bit encoder",
                FakeHost {
                    encodes_10bit: (false, false),
                    ..HOST
                },
                Display,
                true,
                codec,
                8,
            ),
            (
                "one GPU of two is 8-bit",
                FakeHost {
                    encodes_10bit: (true, false),
                    ..HOST
                },
                Display,
                true,
                codec,
                8,
            ),
            ("HDR monitor", portal(true, false), Portal, true, None, 8),
            (
                "SDR monitor",
                portal(false, true),
                Portal,
                true,
                Some(Monitor),
                8,
            ),
            (
                "monitor whose HDR capture failed",
                portal(true, true),
                Portal,
                true,
                Some(MonitorLatched),
                8,
            ),
        ];
        for (name, host, kind, advertised, refused, sdr) in rows {
            let unasked = FakeHost {
                monitor: None,
                ..host
            };
            let ask = |codec: Option<Codec>, host: &FakeHost| {
                let facts = super::colour_facts(true, false);
                colour_with(&facts, || source(kind), codec, host)
            };
            assert_eq!(ask(None, &unasked).hdr, advertised, "{name}: advert");
            for (codec, refused, sdr) in [
                (H264, if advertised { codec } else { refused }, 8),
                (H265, refused, sdr),
                (Av1, refused, sdr),
            ] {
                let host = if codec == H264 { &unasked } else { &host };
                let c = ask(Some(codec), host);
                let hdr = refused.is_none();
                assert_eq!((c.hdr, c.no_hdr), (hdr, refused), "{name}: {codec:?}");
                assert_eq!(c.sdr_bit_depth, sdr, "{name}: {codec:?}");
            }
        }
    }

    /// A client that asks no HDR streams 8-bit SDR and never resolves the launch's source, nor
    /// does the advert of a game with HDR off. That game streams SDR at the source's depth.
    #[test]
    fn no_hdr_ask_reads_no_source() {
        let off = Some(NoHdr::Launch);
        for (hdr_asked, game_hdr_off, codec, refused) in [
            (false, false, Some(H265), None),
            (false, true, Some(H265), None),
            (true, true, None, off),
        ] {
            let facts = super::colour_facts(hdr_asked, game_hdr_off);
            let c = colour_with(&facts, || panic!("no source"), codec, &HOST);
            assert_eq!((c.hdr, c.bit_depth(), c.no_hdr), (false, 8, refused));
        }
        let facts = super::colour_facts(true, true);
        let c = colour_with(&facts, || source(SourceKind::Display), Some(H265), &HOST);
        assert_eq!((c.hdr, c.bit_depth(), c.no_hdr), (false, 10, off));
    }

    /// A PyroWave client is advertised 4:4:4 by the host's switch alone. Its ANNOUNCE names a
    /// size, which can close it too. The H.26x encoder has no say.
    #[test]
    fn a_pyrowave_444_ask_ends_at_the_switch_or_the_size() {
        use crate::session_plan::No444::{Host, Size};
        let host = |chroma_444, pyrowave_fits_444| FakeHost {
            chroma_444,
            pyrowave_fits_444,
            ingests_444: false,
            ..HOST
        };
        let announce = Some((7680, 4320));
        for (host, size, closed) in [
            (host(true, true), None, None),
            (host(true, false), None, None),
            (host(false, true), None, Some(Host)),
            (host(true, true), announce, None),
            (host(true, false), announce, Some(Size)),
            (host(false, false), announce, Some(Host)),
        ] {
            let facts = crate::session_plan::ColourFacts {
                asks_444: true,
                size,
                ..super::colour_facts(false, false)
            };
            let codec = Some(Codec::PyroWave);
            let c = colour_with(&facts, || panic!("no source"), codec, &host);
            assert_eq!((c.no_444, c.bit_depth()), (closed, 8), "{size:?}");
            assert_eq!(c.chroma.is_444(), closed.is_none(), "{size:?}");
        }
    }

    /// The ANNOUNCE is refused by the answer for a 4:4:4 ask without HDR, and its stream may be
    /// 10-bit HDR or SDR. Where this host offers PyroWave, its encoder gives them one answer.
    #[test]
    fn a_pyrowave_444_ask_has_one_answer_at_every_depth() {
        use crate::encode::Codec::PyroWave;
        if crate::encode::offer_caps() & punktfunk_core::quic::CODEC_PYROWAVE == 0 {
            return;
        }
        let encoder = crate::encode::resolve();
        let encodes = |depth| encoder.can_encode_444_at_depth(PyroWave, depth);
        for (display_hdr, pyrowave_fits_444) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let host = FakeHost {
                display_hdr,
                pyrowave_fits_444,
                encodes_444: (encodes(8), encodes(10)),
                ..HOST
            };
            let ask = |hdr_asked, game_hdr_off| {
                let facts = crate::session_plan::ColourFacts {
                    asks_444: true,
                    size: Some((1920, 1080)),
                    ..super::colour_facts(hdr_asked, game_hdr_off)
                };
                colour_with(
                    &facts,
                    || source(SourceKind::Display),
                    Some(PyroWave),
                    &host,
                )
            };
            let refused = ask(false, false).no_444;
            for game_hdr_off in [false, true] {
                let c = ask(true, game_hdr_off);
                let row = format!("HDR display {display_hdr}, HDR off {game_hdr_off}");
                assert_eq!((c.bit_depth(), c.no_444), (10, refused), "{row}");
            }
        }
    }

    /// A launch that shares an SDR display has the depth of its source under the format of a
    /// capture they share, and 8 bits for a client that asked no HDR.
    #[test]
    fn a_joined_sdr_stream_takes_the_depth_of_the_display() {
        use crate::vdisplay::admission::{LiveDisplay, SampleFormat};
        let shared = |bit_depth| {
            Some(SampleFormat {
                bit_depth,
                chroma_444: false,
                full_range: true,
                hdr: false,
            })
        };
        for (hdr_asked, format, depth) in [
            (true, None, 10),
            (true, shared(10), 10),
            (true, shared(8), 8),
            (false, shared(10), 8),
        ] {
            for hdr in [false, true] {
                let owner = LiveDisplay {
                    hdr,
                    format,
                    ..Default::default()
                };
                let facts = super::joined_facts(hdr_asked, &owner);
                let c = colour_with(&facts, || source(SourceKind::Display), Some(H265), &HOST);
                let row = format!("asked {hdr_asked}, lit {hdr}, {format:?}");
                assert_eq!(c.sdr_bit_depth, depth, "{row}");
            }
        }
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

    /// A host set to stream a monitor captures the gamescope that lights it, so a launch's HDR is
    /// judged by that one and not by the gamescope the launch would start.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_launch_on_a_mirrored_gamescope_is_judged_by_the_gamescope_that_runs() {
        use super::{launch_route, launch_source};
        use crate::vdisplay::{policy, GamescopeRoute};
        const TEST: &str = "a_launch_on_a_mirrored_gamescope_is_judged_by_the_gamescope_that_runs";
        if !crate::session_launch::launch_rows::in_scratch_child(module_path!(), TEST) {
            return;
        }
        let steam = Some(crate::vdisplay::AppKind::SteamMode);
        let of_its_own = launch_route(Some(Gamescope), steam);
        assert_eq!(launch_source(Some(Gamescope), steam), of_its_own);
        let displays = policy::DisplayPolicy {
            screen: Some(policy::DisplayTarget::Monitor("DP-1".into())),
            ..Default::default()
        };
        policy::prefs().set(displays).unwrap();
        let runs = GamescopeRoute::Attach {
            node: "auto".into(),
        };
        let judged = launch_source(Some(Gamescope), steam);
        assert_eq!(judged, Some((Gamescope, Some(runs))));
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

#[cfg(test)]
mod session_tests {
    use super::*;

    /// Mint and read must agree on byte order. A resume must not reuse the old value:
    /// the previous payload may have been seen on the plaintext wire.
    #[cfg(feature = "gamestream")]
    #[test]
    fn av_ping_mint_round_trips_and_changes() {
        let state = test_state();
        let first = state.mint_av_ping();
        assert_eq!(first, state.av_ping_payload(), "advertised != expected");
        let second = state.mint_av_ping();
        assert_ne!(first, second, "a resume must not reuse the payload");
        assert_eq!(second, state.av_ping_payload());
    }

    /// One call must clear both media flags, the launch, and the negotiated stream
    /// config, and be idempotent.
    #[test]
    fn end_session_clears_the_whole_session() {
        use std::sync::atomic::Ordering;
        let state = test_state();
        state.streaming.store(true, Ordering::SeqCst);
        state.audio_streaming.store(true, Ordering::SeqCst);
        *state.launch.lock().unwrap() = Some(LaunchSession {
            gcm_key: [0; 16],
            rikeyid: 0,
            width: 1920,
            height: 1080,
            fps: 60,
            appid: 1,
            host_audio: false,
            peer_ip: None,
            owner_fp: None,
            gamepad: Default::default(),
        });
        #[cfg(feature = "gamestream")]
        {
            *state.stream.lock().unwrap() = Some(stream::StreamConfig {
                width: 1920,
                height: 1080,
                fps: 60,
                packet_size: 1024,
                bitrate_kbps: 20_000,
                codec: crate::encode::Codec::H265,
                chroma: crate::encode::ChromaFormat::Yuv420,
                min_fec: 0,
                hdr: false,
                sdr_bit_depth: 8,
                kept_hdr: None,
                slices: 1, // no-request default; hardware decoders get single-slice AUs
                single_reference: false,
                encrypt_video: false,
                studio_asked: crate::session_plan::StudioAsk::default(),
                encoder: crate::encode::resolve(),
                mirrored: false,
                joined: None,
            });
        }

        assert!(state.end_session("test"), "video was live");
        assert!(!state.streaming.load(Ordering::SeqCst));
        assert!(!state.audio_streaming.load(Ordering::SeqCst));
        assert!(state.launch.lock().unwrap().is_none());
        #[cfg(feature = "gamestream")]
        assert!(state.stream.lock().unwrap().is_none());

        // Second end (`/cancel` racing ENet Disconnect) is a no-op.
        assert!(!state.end_session("test again"));
    }

    /// Compat plane has no close code, so this flag is the only difference between a
    /// player stop and a vanished client. Forgetting it silently downgrades a stop to a drop.
    #[test]
    fn quit_marks_a_teardown_deliberate_and_a_plain_end_does_not() {
        use std::sync::atomic::Ordering;
        let state = test_state();
        assert!(
            !state.quit.load(Ordering::SeqCst),
            "a fresh session is undecided"
        );

        // A drop (ENet vanish / unreachable client) must leave it clear.
        state.streaming.store(true, Ordering::SeqCst);
        state.end_session("client unreachable");
        assert!(!state.quit.load(Ordering::SeqCst));

        state.streaming.store(true, Ordering::SeqCst);
        assert!(state.quit_session("client /cancel"), "video was live");
        assert!(state.quit.load(Ordering::SeqCst));
        assert!(!state.streaming.load(Ordering::SeqCst));
    }

    /// Each row: what is live before the end, and whether it is a quit. Every end lowers both
    /// flags and takes the launch; it answers whether video was live, and only a quit sets `quit`.
    #[test]
    fn an_end_answers_for_video_alone() {
        use std::sync::atomic::Ordering;
        for (video, audio, launch, quit) in [
            (false, false, false, false),
            (false, false, false, true),
            (true, false, false, false),
            (false, true, false, false),
            (false, false, true, false),
            (false, true, true, true),
            (true, true, true, true),
        ] {
            let state = test_state();
            state.streaming.store(video, Ordering::SeqCst);
            state.audio_streaming.store(audio, Ordering::SeqCst);
            if launch {
                *state.launch.lock().unwrap() = Some(LaunchSession {
                    gcm_key: [0; 16],
                    rikeyid: 0,
                    width: 1280,
                    height: 720,
                    fps: 60,
                    appid: 1,
                    host_audio: false,
                    peer_ip: None,
                    owner_fp: None,
                    gamepad: Default::default(),
                });
            }
            let row = (video, audio, launch, quit);
            let answer = if quit {
                state.quit_session("row")
            } else {
                state.end_session("row")
            };
            assert_eq!(answer, video, "{row:?}");
            assert!(!state.streaming.load(Ordering::SeqCst), "{row:?}");
            assert!(!state.audio_streaming.load(Ordering::SeqCst), "{row:?}");
            assert!(state.launch.lock().unwrap().is_none(), "{row:?}");
            assert_eq!(state.quit.load(Ordering::SeqCst), quit, "{row:?}");
        }
    }
}
