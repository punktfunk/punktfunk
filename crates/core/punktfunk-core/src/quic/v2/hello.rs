//! The handshake: `ClientHello` → `ServerHello` → `Ready`.
//!
//! A [`ClientHello`] decodes to a [`Hello`] plus what the client adds beside it, a
//! [`ServerHello`] to a [`Welcome`]. Decoding folds what this build cannot honour onto its
//! default (unknown codec to HEVC, unsupported rate to [`crate::audio::SAMPLE_RATE_HZ`], bad name
//! to none), so host and client logic only sees values it can act on;
//! `tests::hellos_settle_after_one_trip` pins that one trip settles both.
//!
//! The hellos carry no wire version (ALPN picks the wire), no data port (media rides the QUIC
//! path) and no session key (both ends derive it).

use super::features::FeatureSet;
use super::field::*;
use super::msg::{FieldValue, V2Message, PROFILE_ID_MAX};
use super::registry as reg;
use crate::config::{CompositorPref, FecScheme, GamepadPref, Mode};
use crate::crypto::MediaSuite;
use crate::error::Result;
use crate::quic::*;

/// Wire id of a media suite in `ClientHello` and `ServerHello`.
fn suite_id(s: MediaSuite) -> u8 {
    match s {
        MediaSuite::Aes128Gcm => 0,
        MediaSuite::ChaCha20Poly1305 => 1,
    }
}

fn suite_of(id: u8) -> Option<MediaSuite> {
    match id {
        0 => Some(MediaSuite::Aes128Gcm),
        1 => Some(MediaSuite::ChaCha20Poly1305),
        _ => None,
    }
}

/// `client → host`, first frame of the control stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHello {
    pub hello: Hello,
    /// What the client calls itself ([`client_label`]): its build and the shell that dialled
    /// (`"android 0.38.0 console/library"`). A label for the host's log, never a fact it acts
    /// on: two sessions from one device are told apart here instead of by capture.
    pub client_label: Option<String>,
    /// ABR protocol features the client reads, one bit each ([`EXT_ABR_ACK_REASON`] is bit 0).
    /// A later feature takes another bit rather than a field of its own; `0` reads none.
    pub abr_features: u8,
    /// The settings preset this session was dialled with; `None` streams with plain settings.
    pub preset: Option<SessionPreset>,
    /// What this client's OS says about its end of the path. The default is unknown.
    pub link: LinkFacts,
    /// A diagnostic session: serve probes from the bound data plane, never build a pipeline.
    pub probe_only: bool,
    /// The player's PyroWave quality in hundredths of a bit per pixel; `0` leaves the host's.
    pub pyrowave_bpp_x100: u16,
    /// H.264/HEVC slices per picture this client's decoder wants, read only under
    /// [`VIDEO_CAP_MULTI_SLICE`](crate::quic::VIDEO_CAP_MULTI_SLICE); `0` leaves the host's.
    pub slices: u8,
    /// The session this client held, to take back after a drop.
    pub resume: Option<[u8; 16]>,
    /// Media AEADs the client takes, most wanted first. Empty on a carrier that encrypts.
    pub suites: Vec<MediaSuite>,
    /// Bits from 32 up ([`FeatureSet::native`]); `hello`'s capability bytes fill 0–31.
    pub features: FeatureSet,
    /// The profile this device asks to play as. `None` asks nothing.
    pub profile: Option<String>,
    /// Ask for access only: the host closes with [`crate::reject::ACCESS_GRANTED_CLOSE_CODE`]
    /// once this device may connect, and starts no session. An older host streams instead.
    pub access_only: bool,
    /// Every screen this client shows, screen 0 first and matching `hello.mode`; empty for
    /// one. Under [`reg::FEATURE_SCREENS`]. The further screens' views ride as tag 31, their
    /// areas and panel sizes as tag 36.
    pub screens: Vec<super::msg::Screen>,
    /// The size the client shows the picture at, when smaller than `hello.mode`: the host builds
    /// the display at the mode and scales the picture to this before encoding. `None` encodes
    /// the mode.
    pub view: Option<(u32, u32)>,
    /// The screen a preset asks for; `None` leaves it to the host card's pick.
    pub screen_wish: Option<ScreenWish>,
    /// The size the picture has on the client's glass, in millimetres, width then height: the
    /// panel when it fills the screen, less in a window. The host declares a display that size,
    /// at every mode. `None` is unknown and rides as no tag; a zero side reads as `None`.
    pub display_mm: Option<(u16, u16)>,
    /// The size of the whole monitor the picture is on, in millimetres, width then height. The
    /// host reads the density from the picture and the pixel count from the monitor, so a
    /// window scales as its monitor does. `None` rides as no tag: the host then takes the
    /// picture for the whole monitor.
    pub monitor_mm: Option<(u16, u16)>,
    /// The OS the client runs on, as [`platform_id`] reads it ([`PLATFORM`] in core's own
    /// dials). Shown beside a paired device; never a fact the host acts on.
    pub platform: Option<String>,
    /// This client's ML-DSA-87 certificate, offered on a dial with its P-256 one for the host to
    /// hold as this device's pin. [`ServerHello::rollover`] answers it.
    pub rollover: Option<RolloverOffer>,
    /// The headset this client streams to, beside [`reg::FEATURE_VR`]; tag 41. `None` rides as
    /// no tag, and so does a description that does not read.
    pub vr: Option<super::vr::VrHeadset>,
    /// How far the client's read stamps may be off, µs, beside
    /// [`reg::FEATURE_FRAME_REPORT`]; tag 42. A frame that took this much longer to arrive than
    /// to send proves nothing. `None` from a client that did not say.
    pub stamp_error_us: Option<u32>,
    /// Take the asked profile over from the device that streams it; tag 43. The host that places
    /// the profile reads it, any other host ignores it.
    pub take_over: bool,
}

/// A device's offer of its ML-DSA-87 certificate as its pin: tag 37 the fingerprint, tags 38
/// and 39 the proof. A host holds only an offer whose proof verifies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RolloverOffer {
    pub pin: [u8; 32],
    /// The certificate (DER) and its key's signature over
    /// [`crate::tls::device_rollover_message`] of the device's name. Empty from an older client.
    pub cert: Vec<u8>,
    pub sig: Vec<u8>,
}

impl ClientHello {
    /// A `ProfileUnlock` follows this hello on the same stream ([`reg::FEATURE_UNLOCK_FOLLOWS`]):
    /// read it with `FrameReader::read_profile_unlock` before anything else. An older client's
    /// hello reads `false`.
    pub fn unlock_follows(&self) -> bool {
        self.features.has(reg::FEATURE_UNLOCK_FOLLOWS)
    }

    /// This hello, with its offer's proof left off when the hello would pass its cap. The host
    /// then holds nothing, and the dial still lands.
    pub fn within_cap(mut self) -> Self {
        if self.fields().into_body().len() > reg::max_body(Self::TYPE) {
            if let Some(offer) = &mut self.rollover {
                offer.cert.clear();
                offer.sig.clear();
            }
        }
        self
    }
}

impl V2Message for ClientHello {
    const TYPE: u64 = reg::MSG_CLIENT_HELLO;

    fn fields(&self) -> Fields {
        let h = &self.hello;
        let features = FeatureSet::client(h.video_caps, h.client_caps)
            .union(self.features.native())
            .encode();
        let suites: Vec<u8> = self.suites.iter().map(|&s| suite_id(s)).collect();
        let mut f = Fields::new()
            .when(self.resume.is_some(), |f| {
                f.bytes(1, &self.resume.unwrap_or_default())
            })
            .when(!suites.is_empty(), |f| f.bytes(2, &suites));
        f = h.mode.put(f, 3);
        f = f
            .u8(4, h.compositor.to_u8())
            .u8(5, h.gamepad.to_u8())
            .u32(6, h.bitrate_kbps)
            .when(h.name.is_some(), |f| {
                f.str(
                    7,
                    truncate_to(h.name.as_deref().unwrap_or(""), HELLO_NAME_MAX),
                )
            })
            .when(h.launch.is_some(), |f| {
                f.str(
                    8,
                    truncate_to(h.launch.as_deref().unwrap_or(""), HELLO_LAUNCH_MAX),
                )
            })
            .bytes(9, &features)
            .u8(10, h.audio_channels)
            .u8(11, h.video_codecs)
            .u8(12, h.preferred_codec.bits())
            .when(h.display_hdr.is_some(), |f| {
                let mut b = Vec::with_capacity(super::super::HDR_META_BODY_LEN);
                write_hdr_meta_body(&h.display_hdr.unwrap_or_default(), &mut b);
                f.bytes(13, &b)
            })
            .u16(14, h.max_shard_payload)
            .u32(15, h.audio_rate_hz)
            .u8(16, h.audio_bits)
            .u8(17, h.audio_layout)
            .u8(18, h.video_fit);
        // A default value is left out: absence reads back as the same thing.
        let label = self.client_label.as_deref().filter(|l| !l.is_empty());
        let preset = self.preset.as_ref().map(SessionPreset::encode);
        let link = (self.link != LinkFacts::default()).then(|| self.link.encode());
        // An id is never truncated: a cut one would name another profile or none.
        let profile = self
            .profile
            .as_deref()
            .filter(|p| p.len() <= PROFILE_ID_MAX);
        let views = super::msg::screen_views(&self.screens);
        let areas = super::msg::screen_areas(&self.screens);
        // Tag 24 goes before 23; `tests::start_extensions_and_session_fields_ride_along` pins it.
        let f = f
            .when(label.is_some(), |f| f.str(19, label.unwrap_or("")))
            .when(self.abr_features != 0, |f| f.u8(20, self.abr_features))
            .when(preset.is_some(), |f| {
                f.bytes(21, preset.as_deref().unwrap_or_default())
            })
            .when(link.is_some(), |f| f.bytes(22, &link.unwrap_or_default()))
            .when(self.probe_only, |f| f.u8(24, 1))
            .when(self.pyrowave_bpp_x100 != 0, |f| {
                f.bytes(25, &self.pyrowave_bpp_x100.to_le_bytes())
            })
            .when(profile.is_some(), |f| f.str(23, profile.unwrap_or("")))
            .when(self.access_only, |f| f.u8(26, 1))
            .when(!self.screens.is_empty(), |f| self.screens.put(f, 27))
            .when(self.slices != 0, |f| f.u8(28, self.slices))
            .when(h.audio_bitstreams != 0, |f| f.u8(29, h.audio_bitstreams))
            .when(self.view.is_some(), |f| self.view.put(f, 30))
            .when(views.is_some(), |f| {
                f.bytes(31, views.as_deref().unwrap_or_default())
            })
            .when(self.screen_wish.is_some(), |f| {
                let wish = self.screen_wish.as_ref().map(ScreenWish::wire);
                f.bytes(32, &wish.unwrap_or_default())
            });
        let mm = self.display_mm.filter(|&(w, h)| w > 0 && h > 0);
        let monitor = self.monitor_mm.filter(|&(w, h)| w > 0 && h > 0);
        let platform = self.platform.as_deref().and_then(platform_id);
        super::msg::put_exact_rate(f, 33, &h.mode)
            .when(mm.is_some(), |f| {
                let (w, h) = mm.unwrap_or_default();
                f.bytes(34, &[w.to_le_bytes(), h.to_le_bytes()].concat())
            })
            .when(platform.is_some(), |f| {
                f.str(35, platform.as_deref().unwrap_or_default())
            })
            .when(areas.is_some(), |f| {
                f.bytes(36, areas.as_deref().unwrap_or_default())
            })
            .when(self.rollover.is_some(), |f| {
                let offer = self.rollover.clone().unwrap_or_default();
                f.bytes(37, &offer.pin)
                    .when(!offer.cert.is_empty(), |f| f.bytes(38, &offer.cert))
                    .when(!offer.sig.is_empty(), |f| f.bytes(39, &offer.sig))
            })
            .when(monitor.is_some(), |f| {
                let (w, h) = monitor.unwrap_or_default();
                f.bytes(40, &[w.to_le_bytes(), h.to_le_bytes()].concat())
            })
            .when(self.vr.is_some(), |f| {
                f.fields(41, self.vr.as_ref().map(|v| v.fields()).unwrap_or_default())
            })
            .when(self.stamp_error_us.is_some(), |f| {
                f.u32(42, self.stamp_error_us.unwrap_or_default())
            })
            .when(self.take_over, |f| f.u8(43, 1))
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        let mut h = Hello {
            mode: Mode::default(),
            compositor: CompositorPref::Auto,
            gamepad: GamepadPref::Auto,
            bitrate_kbps: 0,
            name: None,
            launch: None,
            video_caps: 0,
            audio_channels: 2,
            video_codecs: 0,
            preferred_codec: CodecPreference::None,
            display_hdr: None,
            client_caps: 0,
            max_shard_payload: 0,
            audio_rate_hz: 0,
            audio_bits: 0,
            audio_layout: 0,
            video_fit: 0,
            audio_bitstreams: 0,
        };
        let (mut resume, mut suites) = (None, Vec::new());
        let (mut client_label, mut abr_features, mut preset) = (None, 0, None);
        let (mut link, mut probe_only) = (LinkFacts::default(), false);
        let (mut pyrowave_bpp_x100, mut slices) = (0u16, 0u8);
        let mut features = FeatureSet::default();
        let (mut profile, mut access_only) = (None, false);
        let (mut screens, mut view, mut views, mut areas) = (Vec::new(), None, None, None);
        let (mut screen_wish, mut exact_mhz, mut display_mm) = (None, 0, None);
        let (mut platform, mut rollover, mut monitor_mm) = (None, None, None);
        let (mut rollover_cert, mut rollover_sig, mut vr) = (Vec::new(), Vec::new(), None);
        let (mut stamp_error_us, mut take_over) = (None, false);
        let mut seen = std::collections::HashSet::new();
        let mut r = FieldReader::new(body);
        while let Some((tag, v)) = r.next_field()? {
            if !seen.insert(tag) {
                return Err(crate::error::PunktfunkError::InvalidArg("repeated field"));
            }
            match tag {
                1 => resume = Some(<[u8; 16]>::try_from(v).map_err(|_| bad())?),
                2 => suites = v.iter().filter_map(|&id| suite_of(id)).collect(),
                3 => h.mode = Mode::get(v)?,
                4 => h.compositor = CompositorPref::from_u8(u8_of(v)?),
                5 => h.gamepad = GamepadPref::from_u8(u8_of(v)?),
                6 => h.bitrate_kbps = u32_of(v)?,
                // A label never fails the handshake: out of bounds, not UTF-8 or holding a
                // control character is no label.
                7 => h.name = label(v, HELLO_NAME_MAX),
                8 => h.launch = label(v, HELLO_LAUNCH_MAX),
                9 => {
                    let f = FeatureSet::decode(v);
                    (h.video_caps, h.client_caps) = (f.video_caps(), f.client_caps());
                    features = f.native();
                }
                10 => h.audio_channels = u8_of(v)?,
                11 => h.video_codecs = u8_of(v)?,
                12 => h.preferred_codec = CodecPreference::from_byte(u8_of(v)?),
                13 => {
                    h.display_hdr =
                        (v.len() == super::super::HDR_META_BODY_LEN).then(|| read_hdr_meta_body(v))
                }
                14 => h.max_shard_payload = u16_of(v)?,
                15 => h.audio_rate_hz = u32_of(v)?,
                16 => h.audio_bits = u8_of(v)?,
                17 => h.audio_layout = u8_of(v)?,
                18 => h.video_fit = u8_of(v)?,
                // What the client adds informs and never gates: a bad value is its default.
                19 => {
                    client_label = Some(crate::quic::client_label(&String::from_utf8_lossy(v)))
                        .filter(|l| !l.is_empty())
                }
                20 => abr_features = v.first().copied().unwrap_or(0),
                21 => preset = SessionPreset::decode(v),
                22 => link = LinkFacts::decode(v),
                23 => profile = label(v, PROFILE_ID_MAX),
                24 => probe_only = true,
                // A short value is no ask, never a failed handshake.
                25 => {
                    pyrowave_bpp_x100 = v
                        .get(..2)
                        .and_then(|b| b.try_into().ok())
                        .map(u16::from_le_bytes)
                        .unwrap_or(0)
                }
                26 => access_only = v.first() == Some(&1),
                27 => screens = <Vec<super::msg::Screen> as FieldValue>::get(v).unwrap_or_default(),
                28 => slices = v.first().copied().unwrap_or(0),
                29 => h.audio_bitstreams = u8_of(v)?,
                30 => view = <Option<(u32, u32)> as FieldValue>::get(v)?,
                31 => views = Some(v),
                32 => screen_wish = ScreenWish::of_wire(v),
                33 => exact_mhz = super::msg::exact_rate_of(v),
                34 => display_mm = mm_of(v),
                35 => platform = std::str::from_utf8(v).ok().and_then(platform_id),
                36 => areas = Some(v),
                // A fingerprint of another length offers nothing.
                37 => rollover = <[u8; 32]>::try_from(v).ok(),
                38 => rollover_cert = v.to_vec(),
                39 => rollover_sig = v.to_vec(),
                40 => monitor_mm = mm_of(v),
                41 => vr = super::vr::VrHeadset::from_value(v),
                42 => stamp_error_us = Some(u32_of(v)?),
                43 => take_over = v.first() == Some(&1),
                _ => {}
            }
        }
        let rollover = rollover.map(|pin| RolloverOffer {
            pin,
            cert: rollover_cert,
            sig: rollover_sig,
        });
        h.mode = h.mode.stating(exact_mhz);
        super::msg::read_screen_views(&mut screens, views.unwrap_or_default());
        super::msg::read_screen_areas(&mut screens, areas.unwrap_or_default());
        // Fold what this build cannot honour onto its default.
        h.audio_channels = crate::audio::normalize_channels(h.audio_channels);
        if h.audio_rate_hz == 0 {
            h.audio_rate_hz = crate::audio::SAMPLE_RATE_HZ;
        }
        if !crate::audio::pcm::depth_is_supported(h.audio_bits) {
            h.audio_bits = crate::audio::pcm::BITS_16;
        }
        Ok(ClientHello {
            hello: h,
            client_label,
            abr_features,
            preset,
            link,
            probe_only,
            pyrowave_bpp_x100,
            slices,
            resume,
            suites,
            features,
            profile,
            access_only,
            screens,
            view,
            screen_wish,
            display_mm,
            monitor_mm,
            platform,
            rollover,
            vr,
            stamp_error_us,
            take_over,
        })
    }
}

/// Tags 34 and 40: `width u16 ‖ height u16`, millimetres. Another length or a zero side is no
/// value, never an error.
fn mm_of(v: &[u8]) -> Option<(u16, u16)> {
    let b: [u8; 4] = v.try_into().ok()?;
    let mm = (
        u16::from_le_bytes([b[0], b[1]]),
        u16::from_le_bytes([b[2], b[3]]),
    );
    (mm.0 > 0 && mm.1 > 0).then_some(mm)
}

fn bad() -> crate::error::PunktfunkError {
    crate::error::PunktfunkError::InvalidArg("bad handshake field")
}

/// 1 to `max` bytes of UTF-8 with no control character, else no label.
fn label(v: &[u8], max: usize) -> Option<String> {
    (!v.is_empty() && v.len() <= max)
        .then(|| std::str::from_utf8(v).ok())
        .flatten()
        .filter(|s| !s.contains(char::is_control))
        .map(String::from)
}

/// Longest connector a [`ScreenEcho::Monitor`] carries; a longer one reads as no echo.
const CONNECTOR_MAX: usize = 64;

/// What a session streams, as its `ServerHello` says: a screen of its own, the monitor it
/// mirrors by connector (`HDMI-A-1`), or a screen another device opened. Tag 28 carries `0x00`,
/// `0xFF`, else the connector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenEcho {
    /// A virtual display the host made for this session.
    Own,
    /// A physical monitor, by connector.
    Monitor(String),
    /// The screen of the session that connected first, sized by it.
    Shared,
}

/// [`ScreenEcho::Shared`] on the wire. Not UTF-8, so an older build reads it as no echo.
const SHARED_WIRE: u8 = 0xFF;

impl ScreenEcho {
    fn wire(&self) -> &[u8] {
        match self {
            ScreenEcho::Own => &[0],
            ScreenEcho::Monitor(c) => c.as_bytes(),
            ScreenEcho::Shared => &[SHARED_WIRE],
        }
    }

    fn of_wire(v: &[u8]) -> Option<Self> {
        match v {
            [0] => Some(ScreenEcho::Own),
            [SHARED_WIRE] => Some(ScreenEcho::Shared),
            _ => label(v, CONNECTOR_MAX).map(ScreenEcho::Monitor),
        }
    }
}

/// How a preset asks to use the host's screens: one of the three roles, or a copy of a monitor
/// by connector. The host weighs it only for a device it lets choose; a wish it can't honour is
/// not made. Spelled `only`, `main`, `second` or `monitor:<connector>`; tag 32 carries `1`,
/// `2`, `3`, or `4` and the connector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenWish {
    Only,
    Main,
    Second,
    Monitor(String),
}

impl ScreenWish {
    /// The preset spelling. Anything else, and an empty or oversized connector, is no wish.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "only" => Some(ScreenWish::Only),
            "main" => Some(ScreenWish::Main),
            "second" => Some(ScreenWish::Second),
            _ => label(s.strip_prefix("monitor:")?.as_bytes(), CONNECTOR_MAX)
                .map(ScreenWish::Monitor),
        }
    }

    fn wire(&self) -> Vec<u8> {
        match self {
            ScreenWish::Only => vec![1],
            ScreenWish::Main => vec![2],
            ScreenWish::Second => vec![3],
            ScreenWish::Monitor(c) => [&[4], c.as_bytes()].concat(),
        }
    }

    fn of_wire(v: &[u8]) -> Option<Self> {
        match v {
            [1] => Some(ScreenWish::Only),
            [2] => Some(ScreenWish::Main),
            [3] => Some(ScreenWish::Second),
            [4, c @ ..] => label(c, CONNECTOR_MAX).map(ScreenWish::Monitor),
            _ => None,
        }
    }
}

/// Writes the spelling [`ScreenWish::parse`] reads.
impl std::fmt::Display for ScreenWish {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScreenWish::Only => f.write_str("only"),
            ScreenWish::Main => f.write_str("main"),
            ScreenWish::Second => f.write_str("second"),
            ScreenWish::Monitor(c) => write!(f, "monitor:{c}"),
        }
    }
}

/// A session's role among the host's screens: the only one, the main one beside the host's
/// monitors, or one more beside them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "lowercase")
)]
pub enum Role {
    Only,
    Main,
    Second,
}

impl Role {
    pub fn to_u8(self) -> u8 {
        match self {
            Role::Only => 1,
            Role::Main => 2,
            Role::Second => 3,
        }
    }

    /// `0` is no role, so it reads as `None` like an unknown byte.
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Role::Only),
            2 => Some(Role::Main),
            3 => Some(Role::Second),
            _ => None,
        }
    }
}

/// Why a session's screen is not the one its device asked for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(
    feature = "serde",
    derive(serde::Serialize, serde::Deserialize),
    serde(rename_all = "snake_case")
)]
pub enum RoleReason {
    AsAsked,
    /// The device may not choose its screen on this host.
    NotAllowed,
    /// An earlier session decided what the host's monitors do.
    MonitorsHeld,
    /// The monitor asked for is off, taken or missing.
    Unavailable,
    /// This desktop has no monitors.
    NoMonitors,
}

impl RoleReason {
    pub fn to_u8(self) -> u8 {
        match self {
            RoleReason::AsAsked => 0,
            RoleReason::NotAllowed => 1,
            RoleReason::MonitorsHeld => 2,
            RoleReason::Unavailable => 3,
            RoleReason::NoMonitors => 4,
        }
    }

    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            0 => Some(RoleReason::AsAsked),
            1 => Some(RoleReason::NotAllowed),
            2 => Some(RoleReason::MonitorsHeld),
            3 => Some(RoleReason::Unavailable),
            4 => Some(RoleReason::NoMonitors),
            _ => None,
        }
    }
}

/// The role a session got and why it differs from the one asked, as its `ServerHello` says.
/// Tag 30 carries the role byte (`0` none) and the reason byte; anything else is no echo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleEcho {
    /// `None` when the session has no role: it copies a monitor, or the host has none.
    pub role: Option<Role>,
    pub reason: RoleReason,
}

impl RoleEcho {
    fn wire(self) -> [u8; 2] {
        [self.role.map_or(0, Role::to_u8), self.reason.to_u8()]
    }

    fn of_wire(v: &[u8]) -> Option<Self> {
        let &[role, reason] = v else { return None };
        Some(RoleEcho {
            role: match role {
                0 => None,
                r => Some(Role::from_u8(r)?),
            },
            reason: RoleReason::from_u8(reason)?,
        })
    }
}

/// `host → client`: the session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerHello {
    pub welcome: Welcome,
    /// Names this session for a reconnect ([`ClientHello::resume`]) and binds the media keys.
    pub session_id: [u8; 16],
    /// The host instant, Unix ns, that media capture time 0 stands for.
    pub clock_origin_ns: u64,
    /// The media AEAD; `None` on a carrier that already encrypts.
    pub suite: Option<MediaSuite>,
    /// Native bits in force: the ones both ends set ([`ClientHello::features`]).
    pub features: FeatureSet,
    /// The profile this session resolved to. `None` from a host without profiles.
    pub profile: Option<String>,
    /// The screen this session streams. `None` from a host that does not say.
    pub screen: Option<ScreenEcho>,
    /// The size the host encodes the first screen at when it scales the mode down for the
    /// client's view. `None` encodes the mode, as an older host always does.
    pub picture: Option<(u32, u32)>,
    /// The role this session got among the host's screens. `None` from a host that does not say.
    pub role: Option<RoleEcho>,
    /// The fingerprint of the host's ML-DSA-87 certificate, once the host holds the client's
    /// [`ClientHello::rollover`] as that device's pin. The client holds it as the host's pin.
    pub rollover: Option<[u8; 32]>,
    /// The host's answer to [`ClientHello::vr`], beside [`reg::FEATURE_VR`]; tag 33. Read it
    /// through [`super::vr::in_force`].
    pub vr: Option<super::vr::VrAnswer>,
}

impl ServerHello {
    /// Whether this answer stays inside what a client offered: a mode and picture in reach,
    /// and a codec from `video_codecs`, the client's `Hello::video_codecs`. Every client asks
    /// before it sizes a decoder from the answer, the browser too, which builds without `quic`.
    pub fn within_offer(&self, video_codecs: u8) -> bool {
        let w = &self.welcome;
        w.mode.in_reach()
            && crate::config::picture_in_reach(self.picture)
            && w.codec.bit() & advertised(video_codecs) != 0
    }
}

impl V2Message for ServerHello {
    const TYPE: u64 = reg::MSG_SERVER_HELLO;

    fn fields(&self) -> Fields {
        let w = &self.welcome;
        let features = FeatureSet::host(w.host_caps, w.host_caps2)
            .union(self.features.native())
            .encode();
        let c = w.color;
        let mut f = Fields::new()
            .bytes(1, &self.session_id)
            .u64(2, self.clock_origin_ns)
            .when(self.suite.is_some(), |f| {
                f.u8(3, self.suite.map_or(0, suite_id))
            })
            .bytes(4, &features);
        f = w.mode.put(f, 5);
        f = f
            .u8(6, w.fec.scheme as u8)
            .u8(7, w.fec.fec_percent)
            .u16(8, w.fec.max_data_per_block)
            .u16(9, w.shard_payload)
            .u32(10, w.frames)
            .u8(11, w.compositor.to_u8())
            .u8(12, w.gamepad.to_u8())
            .u32(13, w.bitrate_kbps)
            .u8(14, w.bit_depth)
            .bytes(15, &[c.primaries, c.transfer, c.matrix, c.full_range])
            .u8(16, w.chroma_format)
            .u8(17, w.audio_channels)
            .u8(18, w.codec.bit())
            .u16(19, w.mgmt_port)
            .u32(20, w.grants)
            .u32(21, w.expires_in_secs)
            .u8(22, w.audio_codec)
            .u32(23, w.audio_rate_hz)
            .u8(24, w.audio_bits)
            .u16(25, w.audio_frame_us)
            .u8(26, w.audio_layout)
            .when(self.profile.is_some(), |f| {
                f.str(27, self.profile.as_deref().unwrap_or(""))
            })
            .when(self.screen.is_some(), |f| {
                f.bytes(28, self.screen.as_ref().map_or(&[][..], ScreenEcho::wire))
            });
        let f = self.picture.put(f, 29).when(self.role.is_some(), |f| {
            f.bytes(30, &self.role.map_or([0; 2], RoleEcho::wire))
        });
        super::msg::put_exact_rate(f, 31, &w.mode)
            .when(self.rollover.is_some(), |f| {
                f.bytes(32, &self.rollover.unwrap_or_default())
            })
            .when(self.vr.is_some(), |f| {
                f.fields(33, self.vr.map(|v| v.fields()).unwrap_or_default())
            })
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        let mut w = Welcome::unstated();
        let (mut session_id, mut clock_origin_ns, mut suite) = (None, 0, None);
        let mut features = FeatureSet::default();
        let (mut profile, mut screen, mut picture, mut role) = (None, None, None, None);
        let (mut exact_mhz, mut rollover, mut vr) = (0, None, None);
        let mut seen = std::collections::HashSet::new();
        let mut r = FieldReader::new(body);
        while let Some((tag, v)) = r.next_field()? {
            if !seen.insert(tag) {
                return Err(crate::error::PunktfunkError::InvalidArg("repeated field"));
            }
            match tag {
                1 => session_id = Some(<[u8; 16]>::try_from(v).map_err(|_| bad())?),
                2 => clock_origin_ns = u64_of(v)?,
                // An id this build does not know cannot open the media; refuse the session.
                3 => suite = Some(suite_of(u8_of(v)?).ok_or_else(bad)?),
                4 => {
                    let f = FeatureSet::decode(v);
                    (w.host_caps, w.host_caps2) = (f.host_caps(), f.host_caps2());
                    features = f.native();
                }
                5 => w.mode = Mode::get(v)?,
                6 => {
                    w.fec.scheme = if u8_of(v)? == 1 {
                        FecScheme::Gf16
                    } else {
                        FecScheme::Gf8
                    }
                }
                7 => w.fec.fec_percent = u8_of(v)?,
                8 => w.fec.max_data_per_block = u16_of(v)?,
                9 => w.shard_payload = u16_of(v)?,
                10 => w.frames = u32_of(v)?,
                11 => w.compositor = CompositorPref::from_u8(u8_of(v)?),
                12 => w.gamepad = GamepadPref::from_u8(u8_of(v)?),
                13 => w.bitrate_kbps = u32_of(v)?,
                14 => w.bit_depth = u8_of(v)?,
                15 => {
                    let c: [u8; 4] = v.try_into().map_err(|_| bad())?;
                    w.color = ColorInfo {
                        primaries: c[0],
                        transfer: c[1],
                        matrix: c[2],
                        full_range: c[3],
                    };
                }
                16 => w.chroma_format = u8_of(v)?,
                17 => w.audio_channels = u8_of(v)?,
                18 => w.codec = Codec::from_peer_bit(u8_of(v)?),
                19 => w.mgmt_port = u16_of(v)?,
                20 => w.grants = u32_of(v)?,
                21 => w.expires_in_secs = u32_of(v)?,
                22 => w.audio_codec = u8_of(v)?,
                23 => w.audio_rate_hz = u32_of(v)?,
                24 => w.audio_bits = u8_of(v)?,
                25 => w.audio_frame_us = u16_of(v)?,
                26 => w.audio_layout = u8_of(v)?,
                27 => profile = label(v, PROFILE_ID_MAX),
                28 => screen = ScreenEcho::of_wire(v),
                29 => picture = <Option<(u32, u32)> as FieldValue>::get(v)?,
                30 => role = RoleEcho::of_wire(v),
                31 => exact_mhz = super::msg::exact_rate_of(v),
                32 => rollover = <[u8; 32]>::try_from(v).ok(),
                33 => vr = super::vr::VrAnswer::from_value(v),
                _ => {}
            }
        }
        w.mode = w.mode.stating(exact_mhz);
        // Fold what this build cannot honour onto its default.
        if w.chroma_format != CHROMA_IDC_444 {
            w.chroma_format = CHROMA_IDC_420;
        }
        w.audio_channels = crate::audio::normalize_channels(w.audio_channels);
        if !crate::audio::pcm::rate_is_supported(w.audio_rate_hz) {
            w.audio_rate_hz = crate::audio::SAMPLE_RATE_HZ;
        }
        if !crate::audio::pcm::depth_is_supported(w.audio_bits) {
            w.audio_bits = crate::audio::pcm::BITS_16;
        }
        if w.audio_frame_us != 0 {
            w.audio_frame_us = w.audio_frame_us.max(1_000);
        }
        Ok(ServerHello {
            welcome: w,
            session_id: session_id.ok_or_else(bad)?,
            clock_origin_ns,
            suite,
            features,
            profile,
            screen,
            picture,
            role,
            rollover,
            vr,
        })
    }
}

/// `client → host`, first frame of the control stream, in place of a [`ClientHello`]: the
/// client asks for a pad session. The fields are a `ClientHello`'s, tag for tag; the host reads
/// the device, its profile and its controller from them, and nothing about a picture.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PadHello(pub ClientHello);

impl V2Message for PadHello {
    const TYPE: u64 = reg::MSG_PAD_HELLO;

    fn fields(&self) -> Fields {
        self.0.fields()
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        ClientHello::from_body(body).map(PadHello)
    }
}

/// `client → host`: reassembler and decoder exist; send the first frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ready {}

impl V2Message for Ready {
    const TYPE: u64 = reg::MSG_READY;

    fn fields(&self) -> Fields {
        Fields::new()
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        let mut r = FieldReader::new(body);
        while r.next_field()?.is_some() {}
        Ok(Ready {})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::FecConfig;
    use proptest::prelude::*;

    fn hello_strategy() -> impl Strategy<Value = Hello> {
        (
            (
                any::<u32>(),
                any::<u32>(),
                any::<u32>(),
                0u8..9,
                0u8..20,
                any::<u32>(),
            ),
            (
                proptest::option::of("[a-zé ]{0,70}"),
                proptest::option::of("[a-z:0-9]{0,130}"),
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
            ),
            (
                proptest::option::of(any::<[u16; 4]>()),
                any::<u8>(),
                any::<u16>(),
                any::<u32>(),
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
            ),
        )
            .prop_map(|(a, b, c)| Hello {
                mode: Mode {
                    width: a.0,
                    height: a.1,
                    refresh_hz: a.2,
                    refresh_mhz: 0,
                },
                compositor: CompositorPref::from_u8(a.3),
                gamepad: GamepadPref::from_u8(a.4),
                bitrate_kbps: a.5,
                name: b.0,
                launch: b.1,
                video_caps: b.2,
                audio_channels: b.3,
                video_codecs: b.4,
                preferred_codec: CodecPreference::from_byte(b.5),
                display_hdr: c.0.map(|p| HdrMeta {
                    display_primaries: [[p[0], p[1]], [p[2], p[3]], [p[0], p[3]]],
                    white_point: [p[1], p[2]],
                    max_display_mastering_luminance: u32::from(p[0]) << 4,
                    min_display_mastering_luminance: 5,
                    max_cll: p[3],
                    max_fall: p[2],
                }),
                // Any byte works: an unknown bit rides through.
                client_caps: c.1,
                max_shard_payload: c.2,
                audio_rate_hz: c.3,
                audio_bits: c.4,
                audio_layout: c.5,
                video_fit: c.6,
                audio_bitstreams: c.7,
            })
    }

    fn welcome_strategy() -> impl Strategy<Value = Welcome> {
        (
            (
                any::<u32>(),
                any::<u32>(),
                any::<u32>(),
                any::<u8>(),
                any::<u16>(),
                any::<u16>(),
            ),
            (
                any::<u32>(),
                0u8..9,
                0u8..20,
                any::<u32>(),
                any::<u8>(),
                any::<[u8; 4]>(),
            ),
            (
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
                any::<u8>(),
                any::<u16>(),
                any::<u32>(),
            ),
            (
                any::<u32>(),
                any::<u8>(),
                any::<u32>(),
                any::<u8>(),
                any::<u16>(),
                any::<u8>(),
                any::<u8>(),
            ),
        )
            .prop_map(|(a, b, c, mut d)| {
                // Opus is 48 kHz / 16-bit with no stated frame, which v1 leaves off the wire.
                if d.1 == AUDIO_CODEC_OPUS {
                    (d.2, d.3, d.4) = (crate::audio::SAMPLE_RATE_HZ, crate::audio::pcm::BITS_16, 0);
                }
                Welcome {
                    mode: Mode {
                        width: a.0,
                        height: a.1,
                        refresh_hz: a.2,
                        refresh_mhz: 0,
                    },
                    fec: FecConfig {
                        scheme: FecScheme::Gf16,
                        fec_percent: a.3,
                        max_data_per_block: a.4,
                    },
                    shard_payload: a.5,
                    frames: b.0,
                    compositor: CompositorPref::from_u8(b.1),
                    gamepad: GamepadPref::from_u8(b.2),
                    bitrate_kbps: b.3,
                    bit_depth: b.4,
                    color: ColorInfo {
                        primaries: b.5[0],
                        transfer: b.5[1],
                        matrix: b.5[2],
                        full_range: b.5[3],
                    },
                    chroma_format: c.0,
                    audio_channels: c.1,
                    codec: Codec::from_peer_bit(c.2),
                    host_caps: c.3,
                    mgmt_port: c.4,
                    grants: c.5,
                    expires_in_secs: d.0,
                    audio_codec: d.1,
                    audio_rate_hz: d.2,
                    audio_bits: d.3,
                    audio_frame_us: d.4,
                    host_caps2: d.5,
                    audio_layout: d.6,
                }
            })
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// One trip folds a `Hello` or `Welcome` to what the far side acts on; a second trip
        /// changes nothing.
        #[test]
        fn hellos_settle_after_one_trip(h in hello_strategy(), w in welcome_strategy()) {
            let ch = ClientHello { hello: h, client_label: None, abr_features: 0, preset: None, link: LinkFacts::default(), probe_only: false, pyrowave_bpp_x100: 0, slices: 0, resume: None, suites: vec![], features: FeatureSet::default(), profile: None, access_only: false, screens: vec![], view: None, screen_wish: None, display_mm: None, monitor_mm: None, platform: None, rollover: None, vr: None, stamp_error_us: None, take_over: false };
            let once = ClientHello::from_body(&ch.fields().into_body()).unwrap();
            let twice = ClientHello::from_body(&once.fields().into_body()).unwrap();
            prop_assert_eq!(twice, once);

            let sh = ServerHello { welcome: w, session_id: [7; 16], clock_origin_ns: 1, suite: None, features: FeatureSet::default(), profile: None, screen: None, picture: None, role: None, rollover: None, vr: None };
            let once = ServerHello::from_body(&sh.fields().into_body()).unwrap();
            let twice = ServerHello::from_body(&once.fields().into_body()).unwrap();
            prop_assert_eq!(twice, once);
        }

        /// Hostile bytes never panic either hello decoder.
        #[test]
        fn hello_decoders_survive_any_bytes(body in proptest::collection::vec(any::<u8>(), 0..300)) {
            let _ = ClientHello::from_body(&body);
            let _ = ServerHello::from_body(&body);
        }
    }

    /// A client takes a host's answer only with a mode and picture in reach and a codec it
    /// offered. A client that offered no codec byte decodes HEVC.
    #[test]
    fn a_welcome_outside_the_offer_is_refused() {
        let mut sh = ServerHello::from_body(&Fields::new().bytes(1, &[7; 16]).into_body()).unwrap();
        sh.welcome.mode = Mode::exact(8192, 8192, 240_000);
        sh.welcome.codec = Codec::PyroWave;
        let offer = CODEC_HEVC | CODEC_PYROWAVE;
        let taken = |change: fn(&mut ServerHello), offer: u8| {
            let mut s = sh.clone();
            change(&mut s);
            s.within_offer(offer)
        };
        assert!(taken(|_| {}, offer));
        assert!(
            !taken(|_| {}, CODEC_HEVC),
            "a codec the client never offered"
        );
        assert!(taken(|s| s.welcome.mode.width = 16_384, offer));
        assert!(!taken(|s| s.welcome.mode.width = 16_385, offer));
        assert!(!taken(|s| s.welcome.mode.refresh_hz = 1_000_001, offer));
        assert!(
            taken(|s| s.welcome.mode = Mode::default(), offer),
            "zero stays legal"
        );
        assert!(!taken(|s| s.picture = Some((16_385, 1080)), offer));
        assert!(
            taken(|s| s.welcome.codec = Codec::H265, 0),
            "no codec byte decodes HEVC"
        );
    }

    /// The exact rate rides `ClientHello` tag 33 and echoes in `ServerHello` tag 31. A hello
    /// without the tag, which is every older peer's, reads the whole rate.
    #[test]
    fn an_exact_rate_rides_both_hellos() {
        let exact = Mode::exact(3840, 2160, 59_940);
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.hello.mode = exact;
        let body = ch.fields().into_body();
        assert_eq!(ClientHello::from_body(&body).unwrap().hello.mode, exact);

        let whole = exact.at_millihz(60_000);
        let old = whole.put(Fields::new(), 3).into_body();
        assert_eq!(ClientHello::from_body(&old).unwrap().hello.mode, whole);
        // 120 Hz beside 59.94: the fraction is another rate's and states nothing.
        let stale = Mode::exact(3840, 2160, 120_000).put(Fields::new(), 3);
        let stale = stale.u32(33, 59_940).into_body();
        let read = ClientHello::from_body(&stale).unwrap().hello.mode;
        assert_eq!(read.millihz(), 120_000);

        let sid = Fields::new().bytes(1, &[7; 16]);
        let mut sh = ServerHello::from_body(&sid.clone().into_body()).unwrap();
        assert_eq!(sh.welcome.mode.millihz(), 0);
        sh.welcome.mode = exact;
        let back = ServerHello::from_body(&sh.fields().into_body()).unwrap();
        assert_eq!(back.welcome.mode, exact);
        let old = whole.put(sid, 5).into_body();
        assert_eq!(ServerHello::from_body(&old).unwrap().welcome.mode, whole);
    }

    /// The stamp error rides `ClientHello` tag 42, last; a client that does not state it adds
    /// nothing, and zero is a statement.
    #[test]
    fn a_stamp_error_rides_client_hello() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        assert_eq!(ch.stamp_error_us, None);
        let silent = ch.fields().into_body();
        for us in [0, 384, 1_000] {
            ch.stamp_error_us = Some(us);
            let body = ch.fields().into_body();
            assert_eq!(body[..silent.len()], silent[..]);
            assert_eq!(body[silent.len()..silent.len() + 2], [42, 4]);
            assert_eq!(ClientHello::from_body(&body).unwrap(), ch);
        }
    }

    /// The monitor's size rides `ClientHello` tag 40 as the picture's rides tag 34, after it.
    #[test]
    fn a_monitor_size_rides_client_hello() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        assert_eq!(ch.monitor_mm, None);
        ch.display_mm = Some((600, 340));
        let windowed = ch.fields().into_body();
        ch.monitor_mm = Some((929, 392));
        let body = ch.fields().into_body();
        assert_eq!(body[..windowed.len()], windowed[..]);
        assert_eq!(body[windowed.len()..], [0x28, 0x04, 0xA1, 0x03, 0x88, 0x01]);
        assert_eq!(ClientHello::from_body(&body).unwrap(), ch);

        ch.monitor_mm = Some((0, 392));
        assert_eq!(ch.fields().into_body(), windowed);
        let torn = Fields::new().bytes(40, &[0xA1, 3, 0x88]).into_body();
        assert_eq!(ClientHello::from_body(&torn).unwrap().monitor_mm, None);
    }

    /// The picture's size rides `ClientHello` tag 34 as `width u16 ‖ height u16`, after
    /// everything else. `None`, a zero side or a torn value is no tag and reads as `None`.
    #[test]
    fn a_display_size_rides_client_hello() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        assert_eq!(ch.display_mm, None);
        let plain = ch.fields().into_body();
        ch.display_mm = Some((600, 340));
        let body = ch.fields().into_body();
        assert_eq!(body[..plain.len()], plain[..]);
        assert_eq!(body[plain.len()..], [0x22, 0x04, 0x58, 0x02, 0x54, 0x01]);
        assert_eq!(ClientHello::from_body(&body).unwrap(), ch);

        ch.display_mm = Some((600, 0));
        assert_eq!(ch.fields().into_body(), plain);
        let read = |v: &[u8]| {
            ClientHello::from_body(&Fields::new().bytes(34, v).into_body())
                .unwrap()
                .display_mm
        };
        assert_eq!(read(&[163, 0, 163, 0]), Some((163, 163)));
        for torn in [
            &[][..],
            &[163, 0, 163],
            &[163, 0, 0, 0],
            &[163, 0, 163, 0, 0],
        ] {
            assert_eq!(read(torn), None, "{torn:02x?}");
        }
    }

    /// The client's offer rides `ClientHello` tag 37, the host's answer `ServerHello` tag 32.
    #[test]
    fn a_rollover_offer_rides_both_hellos() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        assert_eq!(ch.rollover, None);
        let offer = RolloverOffer {
            pin: [0xc1; 32],
            cert: vec![1; 7_500],
            sig: vec![2; 4_627],
        };
        ch.rollover = Some(offer.clone());
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(back.rollover, Some(offer.clone()));
        // An older client's offer is the fingerprint alone.
        ch.rollover = Some(RolloverOffer {
            pin: [0xc1; 32],
            ..RolloverOffer::default()
        });
        let bare = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(bare.rollover, ch.rollover);
        // A fingerprint of another length offers nothing and fails no handshake.
        let short = Fields::new()
            .bytes(37, &[0xc1; 31])
            .bytes(38, &[1])
            .into_body();
        assert_eq!(ClientHello::from_body(&short).unwrap().rollover, None);
        // A proof fits beside the longest name and launch; past the cap it is left off.
        ch.hello.name = Some("n".repeat(HELLO_NAME_MAX));
        ch.hello.launch = Some("l".repeat(HELLO_LAUNCH_MAX));
        ch.rollover = Some(offer.clone());
        assert_eq!(ch.clone().within_cap().rollover, Some(offer));
        ch.hello.launch = Some("l".repeat(reg::max_body(reg::MSG_CLIENT_HELLO)));
        ch.rollover.as_mut().unwrap().cert = vec![1; reg::max_body(reg::MSG_CLIENT_HELLO)];
        let fitted = ch.within_cap();
        assert!(fitted.fields().into_body().len() <= reg::max_body(reg::MSG_CLIENT_HELLO));
        assert_eq!(
            fitted.rollover.map(|o| (o.pin, o.cert.len())),
            Some(([0xc1; 32], 0))
        );

        let mut sh = ServerHello::from_body(&Fields::new().bytes(1, &[0; 16]).into_body()).unwrap();
        assert_eq!(sh.rollover, None);
        sh.rollover = Some([0x4b; 32]);
        let back = ServerHello::from_body(&sh.fields().into_body()).unwrap();
        assert_eq!(back.rollover, Some([0x4b; 32]));
        let long = Fields::new().bytes(1, &[0; 16]).bytes(32, &[0x4b; 33]);
        assert_eq!(
            ServerHello::from_body(&long.into_body()).unwrap().rollover,
            None
        );
    }

    /// The ask rides `ClientHello` tag 23 with the `PROFILES` bit, the echo `ServerHello` tag 27.
    /// An id over [`PROFILE_ID_MAX`] is never sent, and one that arrives is no ask.
    #[test]
    fn a_profile_rides_client_hello_and_echoes() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.profile = Some("9a3f1c2b7e40".into());
        ch.features = FeatureSet::default().with(reg::FEATURE_PROFILES);
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(back.profile.as_deref(), Some("9a3f1c2b7e40"));
        assert!(back.features.has(reg::FEATURE_PROFILES));

        ch.profile = Some("9".repeat(PROFILE_ID_MAX + 1));
        let body = ch.fields().into_body();
        assert_eq!(ClientHello::from_body(&body).unwrap().profile, None);
        let oversized = Fields::new()
            .str(23, &"9".repeat(PROFILE_ID_MAX + 1))
            .into_body();
        assert_eq!(ClientHello::from_body(&oversized).unwrap().profile, None);

        let mut sh = ServerHello::from_body(&Fields::new().bytes(1, &[0; 16]).into_body()).unwrap();
        assert_eq!(sh.profile, None);
        sh.profile = Some("9a3f1c2b7e40".into());
        let back = ServerHello::from_body(&sh.fields().into_body()).unwrap();
        assert_eq!(back.profile.as_deref(), Some("9a3f1c2b7e40"));
    }

    /// An app that asks no takeover sends no tag 43 and no `FEATURE_TAKEN_OVER` of its own, so
    /// its hello is byte for byte the one a build without them sends, and reads as no ask.
    #[test]
    fn a_hello_without_a_takeover_is_the_old_apps_hello() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.profile = Some("9a3f1c2b7e40".into());
        let old = ch.fields().into_body();
        let back = ClientHello::from_body(&old).unwrap();
        assert!(!back.take_over);
        assert!(!back.features.has(reg::FEATURE_TAKEN_OVER));

        ch.take_over = true;
        let asking = ch.fields().into_body();
        assert_eq!(
            asking.strip_prefix(old.as_slice()),
            Some(&Fields::new().u8(43, 1).into_body()[..])
        );
        assert!(ClientHello::from_body(&asking).unwrap().take_over);
    }

    /// The screen echo rides `ServerHello` tag 28, after the profile: `0x00` for the session's
    /// own screen, else the connector. A host that says nothing, or an empty, oversized or
    /// control-character value, reads as no echo.
    #[test]
    fn the_screen_echo_rides_server_hello() {
        let hex = |sh: &ServerHello| -> String {
            let body = sh.fields().into_body();
            body.iter().map(|b| format!("{b:02x}")).collect()
        };
        let mut sh = ServerHello::from_body(&Fields::new().bytes(1, &[0; 16]).into_body()).unwrap();
        assert_eq!(sh.screen, None);
        sh.profile = Some("p1".into());
        assert!(hex(&sh).ends_with("1b027031"), "no echo, no tag 28");
        // The bytes on the wire are pinned: a change here is a wire change.
        sh.screen = Some(ScreenEcho::Own);
        assert!(hex(&sh).ends_with("1b0270311c0100"), "{}", hex(&sh));
        assert_eq!(
            ServerHello::from_body(&sh.fields().into_body()).unwrap(),
            sh
        );
        sh.screen = Some(ScreenEcho::Monitor("HDMI-A-1".into()));
        assert!(
            hex(&sh).ends_with("1b0270311c0848444d492d412d31"),
            "{}",
            hex(&sh)
        );
        assert_eq!(
            ServerHello::from_body(&sh.fields().into_body()).unwrap(),
            sh
        );

        let read = |v: &[u8]| {
            let body = Fields::new().bytes(1, &[0; 16]).bytes(28, v).into_body();
            ServerHello::from_body(&body).unwrap().screen
        };
        assert_eq!(read(b"DP-1"), Some(ScreenEcho::Monitor("DP-1".into())));
        assert_eq!(read(&[]), None);
        assert_eq!(read(&[b'x'; CONNECTOR_MAX + 1]), None);
        assert_eq!(read(b"x\n{\"window\":{\"w\":1,\"h\":1}}"), None);
        assert_eq!(read(b"DP-1\x7f"), None);
    }

    /// A shared screen rides tag 28 as `0xFF`. A build without the variant reads every value but
    /// `0x00` as a connector label, and `0xFF` is none, so it sees no echo, as for a joiner before.
    #[test]
    fn a_shared_screen_rides_the_screen_echo() {
        let mut sh = ServerHello::from_body(&Fields::new().bytes(1, &[0; 16]).into_body()).unwrap();
        sh.screen = Some(ScreenEcho::Shared);
        let body = sh.fields().into_body();
        assert!(body.ends_with(&[0x1c, 0x01, 0xff]), "{body:02x?}");
        assert_eq!(ServerHello::from_body(&body).unwrap(), sh);
        assert_eq!(
            label(&[SHARED_WIRE], CONNECTOR_MAX),
            None,
            "an older build's read"
        );
    }

    /// A wish reads and writes the preset spelling and rides tag 32 as one byte, or `4` and the
    /// connector. Anything else is no wish, never a failed handshake.
    #[test]
    fn a_screen_wish_rides_client_hello() {
        let wishes = [
            ("only", ScreenWish::Only, &[1u8][..]),
            ("main", ScreenWish::Main, &[2]),
            ("second", ScreenWish::Second, &[3]),
            (
                "monitor:HDMI-A-1",
                ScreenWish::Monitor("HDMI-A-1".into()),
                b"\x04HDMI-A-1",
            ),
        ];
        for (spelled, wish, wire) in wishes {
            assert_eq!(ScreenWish::parse(spelled).as_ref(), Some(&wish));
            assert_eq!(wish.to_string(), spelled);
            let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
            ch.screen_wish = Some(wish);
            let body = ch.fields().into_body();
            let field = [&[32, wire.len() as u8][..], wire].concat();
            assert!(body.ends_with(&field), "{spelled}: {body:02x?}");
            assert_eq!(ClientHello::from_body(&body).unwrap(), ch);
        }
        let long = format!("monitor:{}", "x".repeat(CONNECTOR_MAX + 1));
        for nothing in ["", "Only", "monitor", "monitor:", "other", long.as_str()] {
            assert_eq!(ScreenWish::parse(nothing), None, "{nothing:?}");
        }

        let read = |v: &[u8]| {
            let body = Fields::new().bytes(32, v).into_body();
            ClientHello::from_body(&body).unwrap().screen_wish
        };
        let oversized = [&[4u8][..], &[b'x'; CONNECTOR_MAX + 1]].concat();
        for bad in [&[][..], &[0], &[5], &[1, 1], &[4], &[4, 0xFF], &oversized] {
            assert_eq!(read(bad), None, "{bad:02x?}");
        }
        assert_eq!(
            ClientHello::from_body(&Fields::new().into_body())
                .unwrap()
                .screen_wish,
            None
        );
    }

    /// The role echo rides `ServerHello` tag 30 as a role byte and a reason byte. Any other
    /// value is no echo, never a refused session.
    #[test]
    fn the_role_echo_rides_server_hello() {
        let mut sh = ServerHello::from_body(&Fields::new().bytes(1, &[0; 16]).into_body()).unwrap();
        assert_eq!(sh.role, None);
        sh.profile = Some("p1".into());
        sh.role = Some(RoleEcho {
            role: Some(Role::Second),
            reason: RoleReason::MonitorsHeld,
        });
        let body = sh.fields().into_body();
        assert!(
            body.ends_with(&[0x1b, 0x02, b'p', b'1', 0x1e, 0x02, 3, 2]),
            "{body:02x?}"
        );
        assert_eq!(ServerHello::from_body(&body).unwrap(), sh);

        for v in 0..=u8::MAX {
            assert_eq!(
                Role::from_u8(v).map(Role::to_u8),
                (1..=3).contains(&v).then_some(v)
            );
            let reason = RoleReason::from_u8(v).map(RoleReason::to_u8);
            assert_eq!(reason, (v <= 4).then_some(v));
        }
        let read = |v: &[u8]| {
            let body = Fields::new().bytes(1, &[0; 16]).bytes(30, v).into_body();
            ServerHello::from_body(&body).unwrap().role
        };
        let no_monitors = RoleEcho {
            role: None,
            reason: RoleReason::NoMonitors,
        };
        assert_eq!(read(&[0, 4]), Some(no_monitors));
        for bad in [&[][..], &[1], &[1, 0, 0], &[4, 0], &[1, 5]] {
            assert_eq!(read(bad), None, "{bad:02x?}");
        }
    }

    /// A tag this build does not know is skipped, as an older peer skips the tags added after
    /// it.
    #[test]
    fn an_unknown_tag_is_skipped() {
        let ch = Fields::new().u8(10, 6).bytes(35, &[9, 9]).into_body();
        assert_eq!(ClientHello::from_body(&ch).unwrap().hello.audio_channels, 6);
        let sh = Fields::new().bytes(1, &[0; 16]).bytes(31, &[9]).into_body();
        assert_eq!(ServerHello::from_body(&sh).unwrap().session_id, [0; 16]);
    }

    /// A pad hello carries a `ClientHello`'s fields under its own type. A reader that takes
    /// only a `ClientHello` fails it, which is how a host that predates it answers.
    #[test]
    fn a_pad_hello_is_not_read_as_a_client_hello() {
        use super::super::msg::decode;
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.profile = Some("9a3f1c2b7e40".into());
        ch.features = FeatureSet::default().with(reg::FEATURE_PROFILES);
        let wire = PadHello(ch.clone()).encode_v2();
        let (ty, body, _) = split_frame(&wire, reg::max_body).unwrap().unwrap();
        assert_eq!(ty, reg::MSG_PAD_HELLO);
        assert_eq!(decode::<PadHello>(ty, body).unwrap().0, ch);
        assert!(decode::<ClientHello>(ty, body).is_err());
        assert!(decode::<PadHello>(reg::MSG_CLIENT_HELLO, body).is_err());
    }

    /// A tag sent twice fails either hello, whether this build knows the tag or not.
    #[test]
    fn a_repeated_tag_is_refused_by_both_hellos() {
        use crate::error::PunktfunkError::InvalidArg;
        for tag in [200, 6] {
            let twice = Fields::new().u8(tag, 1).u8(tag, 1).into_body();
            let client = ClientHello::from_body(&twice).map(|_| ());
            assert!(
                matches!(client, Err(InvalidArg("repeated field"))),
                "client hello, tag {tag}: {client:?}"
            );
            let server = ServerHello::from_body(&twice).map(|_| ());
            assert!(
                matches!(server, Err(InvalidArg("repeated field"))),
                "server hello, tag {tag}: {server:?}"
            );
        }
    }

    /// The unlock promise rides the feature bits; a hello without it reads `false`.
    #[test]
    fn an_unlock_promise_rides_the_hello() {
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        assert!(!ch.unlock_follows());
        ch.features = ch.features.with(reg::FEATURE_UNLOCK_FOLLOWS);
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert!(back.unlock_follows());
    }

    /// What a client adds is left out at its default, and a value this build cannot use reads
    /// as that default instead of failing the handshake.
    #[test]
    fn client_additions_skip_defaults_and_fold_bad_values() {
        let tags = |ch: &ClientHello| {
            let body = ch.fields().into_body();
            let mut r = FieldReader::new(&body);
            let mut tags = Vec::new();
            while let Some((tag, _)) = r.next_field().unwrap() {
                tags.push(tag);
            }
            tags
        };
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.client_label = Some(String::new());
        assert!(tags(&ch).iter().all(|t| !(19..=25).contains(t)));
        ch.probe_only = true;
        assert!(tags(&ch).contains(&24));
        ch.pyrowave_bpp_x100 = 120;
        assert!(tags(&ch).contains(&25));
        assert!(!tags(&ch).contains(&28));
        ch.slices = 8;
        assert!(tags(&ch).contains(&28));
        assert!(!tags(&ch).contains(&29));
        ch.hello.audio_bitstreams = 0x03;
        assert!(tags(&ch).contains(&29));
        assert!(!tags(&ch).contains(&30));
        ch.view = Some((1366, 768));
        assert!(tags(&ch).contains(&30));

        let read = |tag, v: &[u8]| {
            ClientHello::from_body(&Fields::new().bytes(tag, v).into_body()).unwrap()
        };
        // A bit this build does not know is ignored; bit 0 still reads.
        let future = read(20, &[EXT_ABR_ACK_REASON | 0xF0]);
        assert_eq!(future.abr_features & EXT_ABR_ACK_REASON, EXT_ABR_ACK_REASON);
        assert_eq!(read(20, &[]).abr_features, 0);
        assert_eq!(read(19, b"  deck\n").client_label.as_deref(), Some("deck"));
        assert_eq!(read(19, b"\n").client_label, None);
        assert_eq!(read(21, &[9, b'x']).preset, None);
        assert!(read(24, &[]).probe_only);
        assert_eq!(read(25, &[120, 0]).pyrowave_bpp_x100, 120);
        // A short value is no ask, never a failed handshake.
        assert_eq!(read(25, &[7]).pyrowave_bpp_x100, 0);
        assert_eq!(read(28, &[8]).slices, 8);
        assert_eq!(read(28, &[]).slices, 0);
        assert_eq!(read(29, &[0x02]).hello.audio_bitstreams, 0x02);
        assert!(read(26, &[1]).access_only);
        assert!(!read(26, &[0]).access_only);
        assert!(!read(24, &[]).access_only);
        assert!(read(43, &[1]).take_over);
        assert!(!read(43, &[0]).take_over);
        assert!(!read(24, &[]).take_over);
        assert_eq!(
            read(30, &[0x56, 5, 0, 0, 0, 3, 0, 0]).view,
            Some((1366, 768))
        );
        assert_eq!(read(30, &[0x56, 5, 0, 0]).view, None);
        assert_eq!(read(30, &[0x56, 5, 0, 0, 0, 0, 0, 0]).view, None);
    }

    #[test]
    fn platform_rides_as_tag_35_and_only_as_an_id() {
        let read = |v: &[u8]| {
            ClientHello::from_body(&Fields::new().bytes(35, v).into_body())
                .unwrap()
                .platform
        };
        assert_eq!(read(b"macos").as_deref(), Some("macos"));
        // Not an id is no platform, never a failed handshake or a cleaned-up guess.
        for bad in [&b""[..], b"MacOS", b"mac os", b"\xff", b"seventeen-chars-x"] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        ch.platform = Some(PLATFORM.into());
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(back.platform.as_deref(), Some(PLATFORM));
        // A value that is not an id is left off the wire.
        ch.platform = Some("Not An Id".into());
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(back.platform, None);
    }

    #[test]
    fn pyrowave_only_444_bit_survives_the_hello() {
        use crate::quic::{CLIENT_CAP_PYROWAVE_ONLY_444, VIDEO_CAP_444};
        let mut ch = ClientHello::from_body(&Fields::new().into_body()).unwrap();
        assert_eq!(ch.hello.client_caps & CLIENT_CAP_PYROWAVE_ONLY_444, 0);
        ch.hello.video_caps = VIDEO_CAP_444;
        ch.hello.client_caps = CLIENT_CAP_PYROWAVE_ONLY_444;
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(back.hello.video_caps, VIDEO_CAP_444);
        assert_eq!(back.hello.client_caps, CLIENT_CAP_PYROWAVE_ONLY_444);
    }

    #[test]
    fn start_extensions_and_session_fields_ride_along() {
        let ch = ClientHello {
            rollover: None,
            hello: Hello {
                mode: Mode {
                    width: 1920,
                    height: 1080,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                },
                compositor: CompositorPref::Auto,
                gamepad: GamepadPref::Auto,
                bitrate_kbps: 0,
                name: Some("Deck".into()),
                launch: None,
                video_caps: VIDEO_CAP_CHACHA20,
                audio_channels: 2,
                video_codecs: CODEC_HEVC,
                preferred_codec: CodecPreference::None,
                display_hdr: None,
                client_caps: 0x40,
                max_shard_payload: 1408,
                audio_rate_hz: crate::audio::SAMPLE_RATE_HZ,
                audio_bits: crate::audio::pcm::BITS_16,
                audio_layout: 0,
                video_fit: 0,
                audio_bitstreams: 0,
            },
            client_label: Some("android 0.43".into()),
            abr_features: EXT_ABR_ACK_REASON,
            preset: SessionPreset::new("p1", "Couch"),
            link: LinkFacts {
                kind: IFACE_KIND_ETHERNET,
                mbps: 2_500,
            },
            probe_only: true,
            pyrowave_bpp_x100: 120,
            slices: 0,
            resume: Some([3; 16]),
            suites: vec![MediaSuite::ChaCha20Poly1305, MediaSuite::Aes128Gcm],
            features: FeatureSet::default().with(reg::FEATURE_STREAM_CONFIG),
            profile: None,
            access_only: false,
            screens: vec![],
            view: None,
            screen_wish: None,
            display_mm: None,
            monitor_mm: None,
            platform: None,
            vr: None,
            stamp_error_us: None,
            take_over: false,
        };
        // The bytes on the wire are pinned: a change here is a wire change.
        let frame: String = ch.encode_v2().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            frame,
            "01408301100303030303030303030303030303030302020100030c80070000380400003c000000040100\
             05010006040000000007044465636b090540400000010a01020b01020c01000e0280050f0480bb0000\
             100110110100120100130c616e64726f696420302e3433140101150902703105436f756368160501c4\
             09000018010119027800"
        );
        let back = ClientHello::from_body(&ch.fields().into_body()).unwrap();
        assert_eq!(back, ch);

        // A view rides last, as tag 30.
        let viewed = ClientHello {
            view: Some((1366, 768)),
            ..ch.clone()
        };
        let body: String = viewed
            .fields()
            .into_body()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert!(body.ends_with("190278001e085605000000030000"), "{body}");
        assert_eq!(
            ClientHello::from_body(&viewed.fields().into_body()).unwrap(),
            viewed
        );

        // Screens ride along; a torn list reads as one screen, never a failed handshake.
        let two = ClientHello {
            screens: vec![
                super::super::msg::Screen {
                    mode: ch.hello.mode,
                    primary: true,
                    ..Default::default()
                },
                super::super::msg::Screen {
                    index: 1,
                    mode: ch.hello.mode,
                    x: 1920,
                    ..Default::default()
                },
            ],
            ..ch.clone()
        };
        assert_eq!(
            ClientHello::from_body(&two.fields().into_body()).unwrap(),
            two
        );
        let torn = ch.fields().bytes(27, &[1, 2, 3]).into_body();
        assert!(ClientHello::from_body(&torn).unwrap().screens.is_empty());

        // A further screen's view rides last, as tag 31; a torn one reads as none.
        let mut viewed = two.clone();
        viewed.screens[1].view = Some((1280, 720));
        let body = viewed.fields().into_body();
        let records = two.fields().into_body();
        assert_eq!(body[..records.len()], records[..]);
        assert_eq!(
            body[records.len()..],
            [0x1F, 0x0C, 0x01, 0, 0, 0, 0x00, 0x05, 0, 0, 0xD0, 0x02, 0, 0]
        );
        assert_eq!(ClientHello::from_body(&body).unwrap(), viewed);
        let torn = two.fields().bytes(31, &body[records.len() + 2..][..11]);
        assert_eq!(ClientHello::from_body(&torn.into_body()).unwrap(), two);

        // A screen wish rides last, as tag 32: everything before it is the hello without it.
        let wished = ClientHello {
            screen_wish: Some(ScreenWish::Monitor("DP-1".into())),
            ..viewed.clone()
        };
        let body = wished.fields().into_body();
        let plain = viewed.fields().into_body();
        assert_eq!(body[..plain.len()], plain[..]);
        assert_eq!(
            body[plain.len()..],
            [0x20, 0x05, 0x04, b'D', b'P', b'-', b'1']
        );
        assert_eq!(ClientHello::from_body(&body).unwrap(), wished);

        // A further screen's area and panel size ride last, as tag 36.
        let placed = {
            let mut p = wished.clone();
            p.screens[1].area = Some(super::super::msg::ScreenArea {
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
            });
            p.screens[1].panel_mm = Some((527, 296));
            p
        };
        let body = placed.fields().into_body();
        let plain = wished.fields().into_body();
        assert_eq!(body[..plain.len()], plain[..]);
        assert_eq!(body[plain.len()..plain.len() + 2], [0x24, 0x18]);
        assert_eq!(ClientHello::from_body(&body).unwrap(), placed);

        let sh = ServerHello {
            rollover: None,
            welcome: ServerHello::from_body(&Fields::new().bytes(1, &[0; 16]).into_body())
                .unwrap()
                .welcome,
            session_id: [9; 16],
            clock_origin_ns: 1_700_000_000_000_000_000,
            suite: Some(MediaSuite::ChaCha20Poly1305),
            features: FeatureSet::default().with(reg::FEATURE_STREAM_CONFIG),
            profile: None,
            screen: None,
            picture: Some((1920, 1080)),
            role: None,
            vr: None,
        };
        assert_eq!(
            ServerHello::from_body(&sh.fields().into_body()).unwrap(),
            sh
        );
        // A ServerHello without a session id, or with a suite this build lacks, is refused.
        assert!(ServerHello::from_body(&Fields::new().u64(2, 1).into_body()).is_err());
        let unknown_suite = Fields::new().bytes(1, &[0; 16]).u8(3, 9).into_body();
        assert!(ServerHello::from_body(&unknown_suite).is_err());
        assert_eq!(
            Ready::from_body(&Ready {}.fields().into_body()).unwrap(),
            Ready {}
        );
    }
}
