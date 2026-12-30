//! The post-handshake messages on the v2 wire: the same structs as `punktfunk/1`, each a frame
//! of tagged fields ([`V2Message`]).
//!
//! A field the sender leaves out decodes to its type's zero, so a message gains a field by
//! taking a new tag and an older reader skips it. Each message keeps `punktfunk/1`'s bounds on
//! what it holds (name and reason lengths, cursor size, clipboard kinds), checked on decode.
//! Tags are per message and, like every number on this wire, never reused.

use super::features::FeatureSet;
use super::field::*;
use super::registry as reg;
use crate::config::{CompositorPref, Mode};
use crate::error::{PunktfunkError, Result};
use crate::quic::*;
/// The buffer [`ProfileUnlock::secret`] lives in, for callers that build one.
pub use zeroize::Zeroizing;

/// One v2 control or pairing message.
pub trait V2Message: Sized {
    const TYPE: u64;
    fn fields(&self) -> Fields;
    fn from_body(body: &[u8]) -> Result<Self>;

    /// The whole frame: `type ‖ len ‖ fields`.
    fn encode_v2(&self) -> Vec<u8> {
        self.fields().frame(Self::TYPE)
    }
}

/// How one struct field crosses the v2 wire. Absent decodes to `Default`.
pub trait FieldValue: Sized + Default {
    fn put(&self, f: Fields, tag: u64) -> Fields;
    fn get(v: &[u8]) -> Result<Self>;
}

impl FieldValue for u8 {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u8(tag, *self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        u8_of(v)
    }
}

impl FieldValue for u16 {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u16(tag, *self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        u16_of(v)
    }
}

impl FieldValue for u32 {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u32(tag, *self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        u32_of(v)
    }
}

impl FieldValue for u64 {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u64(tag, *self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        u64_of(v)
    }
}

impl FieldValue for bool {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.bool(tag, *self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        bool_of(v)
    }
}

impl FieldValue for String {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.str(tag, self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        str_of(v, v.len()).map(str::to_string)
    }
}

impl FieldValue for Vec<u8> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.bytes(tag, self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        Ok(v.to_vec())
    }
}

/// A codec's bit. A byte no codec has reads as HEVC ([`Codec::from_peer_bit`]).
impl FieldValue for Codec {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u8(tag, self.bit())
    }
    fn get(v: &[u8]) -> Result<Self> {
        u8_of(v).map(Codec::from_peer_bit)
    }
}

impl FieldValue for [u8; 32] {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.bytes(tag, self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        v.try_into()
            .map_err(|_| PunktfunkError::InvalidArg("32-byte field of another length"))
    }
}

/// A fingerprint a message may leave out: `None` writes nothing, so a message without one
/// keeps the bytes it had before the field existed.
impl FieldValue for Option<[u8; 32]> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        match self {
            Some(fp) => f.bytes(tag, fp),
            None => f,
        }
    }
    fn get(v: &[u8]) -> Result<Self> {
        <[u8; 32]>::get(v).map(Some)
    }
}

/// A mode's exact rate, `u32` millihertz in a tag of its own beside the 12-byte value. Left
/// out for a whole rate, so a peer that skips the tag streams at `refresh_hz`.
pub(crate) fn put_exact_rate(f: Fields, tag: u64, mode: &Mode) -> Fields {
    let mhz = mode.millihz();
    f.when(mhz % 1000 != 0, |f| f.u32(tag, mhz))
}

/// The millihertz of [`put_exact_rate`]; a value of another shape states nothing.
pub(crate) fn exact_rate_of(v: &[u8]) -> u32 {
    u32_of(v).unwrap_or(0)
}

/// `width u32 ‖ height u32 ‖ refresh_hz u32` as one 12-byte value. The exact rate rides
/// beside it ([`put_exact_rate`]).
impl FieldValue for Mode {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        let mut b = [0u8; 12];
        b[..4].copy_from_slice(&self.width.to_le_bytes());
        b[4..8].copy_from_slice(&self.height.to_le_bytes());
        b[8..].copy_from_slice(&self.refresh_hz.to_le_bytes());
        f.bytes(tag, &b)
    }
    fn get(v: &[u8]) -> Result<Self> {
        let b: &[u8; 12] = v
            .try_into()
            .map_err(|_| PunktfunkError::InvalidArg("mode field of another length"))?;
        let at = |o: usize| u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]);
        Ok(Mode {
            width: at(0),
            height: at(4),
            refresh_hz: at(8),
            refresh_mhz: 0,
        })
    }
}

/// A picture size, `width u32 ‖ height u32` as one 8-byte value. `None` and a zero axis are
/// left out; a value of another length or with a zero axis reads as `None`, never an error.
impl FieldValue for Option<(u32, u32)> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        match *self {
            Some((w, h)) if w > 0 && h > 0 => {
                let mut b = [0u8; 8];
                b[..4].copy_from_slice(&w.to_le_bytes());
                b[4..].copy_from_slice(&h.to_le_bytes());
                f.bytes(tag, &b)
            }
            _ => f,
        }
    }
    fn get(v: &[u8]) -> Result<Self> {
        let Ok(b) = <[u8; 8]>::try_from(v) else {
            return Ok(None);
        };
        let w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        let h = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
        Ok((w > 0 && h > 0).then_some((w, h)))
    }
}

/// `width u16 ‖ height u16` millimetres as one 4-byte value: a zero side is
/// [`DisplaySize::Unknown`], and [`DisplaySize::Kept`] is left out. A value of another length reads
/// as kept, never an error.
impl FieldValue for DisplaySize {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        let (w, h) = match *self {
            DisplaySize::Kept => return f,
            DisplaySize::Unknown => (0, 0),
            DisplaySize::Mm(w, h) => (w, h),
        };
        f.bytes(tag, &[w.to_le_bytes(), h.to_le_bytes()].concat())
    }
    fn get(v: &[u8]) -> Result<Self> {
        let Ok(b) = <[u8; 4]>::try_from(v) else {
            return Ok(DisplaySize::Kept);
        };
        let mm = (
            u16::from_le_bytes([b[0], b[1]]),
            u16::from_le_bytes([b[2], b[3]]),
        );
        Ok(DisplaySize::changed(Some(mm)))
    }
}

impl FieldValue for LaunchOutcomeKind {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u8(tag, *self as u8)
    }
    fn get(v: &[u8]) -> Result<Self> {
        Ok(LaunchOutcomeKind::from_u8(u8_of(v)?))
    }
}

impl FieldValue for StartStage {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u8(tag, *self as u8)
    }
    fn get(v: &[u8]) -> Result<Self> {
        Ok(StartStage::from_u8(u8_of(v)?))
    }
}

/// The wire byte the Welcome carries. A byte no row has reads as `Auto`.
impl FieldValue for CompositorPref {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.u8(tag, self.to_u8())
    }
    fn get(v: &[u8]) -> Result<Self> {
        u8_of(v).map(CompositorPref::from_u8)
    }
}

impl FieldValue for FeatureSet {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.bytes(tag, &self.encode())
    }
    fn get(v: &[u8]) -> Result<Self> {
        Ok(FeatureSet::decode(v))
    }
}

/// A yes or no a message may leave out: `None` writes nothing.
impl FieldValue for Option<bool> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        match self {
            Some(b) => f.bool(tag, *b),
            None => f,
        }
    }
    fn get(v: &[u8]) -> Result<Self> {
        bool_of(v).map(Some)
    }
}

/// A byte a message may leave out: `None` writes nothing.
impl FieldValue for Option<u8> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        match self {
            Some(b) => f.u8(tag, *b),
            None => f,
        }
    }
    fn get(v: &[u8]) -> Result<Self> {
        u8_of(v).map(Some)
    }
}

/// Name-value pairs as one value: a nested `{1 => name, 2 => value}` field per pair.
impl FieldValue for Vec<(String, String)> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        let pairs = self.iter().fold(Fields::new(), |all, (name, value)| {
            all.fields(1, Fields::new().str(1, name).str(2, value))
        });
        f.fields(tag, pairs)
    }
    fn get(v: &[u8]) -> Result<Self> {
        let mut out = Vec::new();
        let mut pairs = FieldReader::new(v);
        while let Some((_, pair)) = pairs.next_field()? {
            let (mut name, mut value) = (String::new(), String::new());
            let mut r = FieldReader::new(pair);
            while let Some((tag, b)) = r.next_field()? {
                match tag {
                    1 => name = String::get(b)?,
                    2 => value = String::get(b)?,
                    _ => {}
                }
            }
            out.push((name, value));
        }
        Ok(out)
    }
}

/// A [`V2Message`] for a plain struct: `tag => field` per member, then an optional `exact`
/// tag for the rate of a [`Mode`] member ([`put_exact_rate`]), then an optional check of the
/// decoded value. Every member's type is a [`FieldValue`].
macro_rules! v2_message {
    ($ty:ident = $id:expr, { $($tag:literal => $field:ident),* $(,)? }
        $(, exact $etag:literal => $emode:ident)? $(, check $check:expr)?) => {
        impl V2Message for $ty {
            const TYPE: u64 = $id;

            fn fields(&self) -> Fields {
                let f = Fields::new();
                $( let f = FieldValue::put(&self.$field, f, $tag); )*
                $( let f = put_exact_rate(f, $etag, &self.$emode); )?
                f
            }

            fn from_body(body: &[u8]) -> Result<Self> {
                $( let mut $field = None; )*
                $( let mut exact_mhz: u32 = { let _ = $etag; 0 }; )?
                let mut r = FieldReader::new(body);
                while let Some((tag, v)) = r.next_field()? {
                    match tag {
                        $( $tag => set_once(&mut $field, FieldValue::get(v)?)?, )*
                        $( $etag => exact_mhz = exact_rate_of(v), )?
                        _ => {}
                    }
                }
                #[allow(unused_mut)]
                let mut m = $ty { $( $field: $field.unwrap_or_default(), )* };
                $( m.$emode = m.$emode.stating(exact_mhz); )?
                $(
                    let check: fn(&$ty) -> bool = $check;
                    if !check(&m) {
                        return Err(PunktfunkError::InvalidArg(concat!("bad ", stringify!($ty))));
                    }
                )?
                Ok(m)
            }
        }
    };
}

v2_message!(PairRequest = reg::MSG_PAIR_REQUEST,
    { 1 => name, 2 => spake_a, 3 => device_key, 4 => rollover, 5 => device_sig },
    check |m| m.name.len() <= HELLO_NAME_MAX);
v2_message!(PairChallenge = reg::MSG_PAIR_CHALLENGE, { 1 => spake_b, 2 => confirm });
v2_message!(PairProof = reg::MSG_PAIR_PROOF, { 1 => confirm });
v2_message!(PairResult = reg::MSG_PAIR_RESULT, { 1 => ok, 2 => rollover, 3 => name, 4 => prove });
v2_message!(AuthChallenge = reg::MSG_AUTH_CHALLENGE, { 1 => nonce });
v2_message!(AuthResponse = reg::MSG_AUTH_RESPONSE, { 1 => device_key, 2 => signature });
v2_message!(Refused = reg::MSG_REFUSED,
    { 1 => code, 2 => reason, 3 => reason_id, 4 => reason_params },
    check |m| m.bounded());

v2_message!(Reconfigure = reg::MSG_RECONFIGURE,
    { 1 => mode, 2 => exclude_codecs, 3 => view, 5 => display_mm, 6 => monitor_mm, 7 => hdr },
    exact 4 => mode);
v2_message!(Reconfigured = reg::MSG_RECONFIGURED,
    { 1 => accepted, 2 => mode, 3 => exclude_codecs, 5 => hdr }, exact 4 => mode,
    check |m| m.mode.in_reach());
v2_message!(SetBitrate = reg::MSG_SET_BITRATE, { 1 => bitrate_kbps, 2 => by_user });
v2_message!(RateLine = reg::MSG_RATE_LINE, { 1 => code, 2 => bitrate_kbps, 3 => loss_ppm });
v2_message!(HostLoad = reg::MSG_HOST_LOAD, { 1 => cpu_pct, 2 => gpu_pct },
    check |m| [m.cpu_pct, m.gpu_pct].into_iter().flatten().all(|p| p <= 100));
v2_message!(PipelineGap = reg::MSG_PIPELINE_GAP, { 1 => gap_ms });
v2_message!(ProbeShaped = reg::MSG_PROBE_REQUEST,
    { 1 => target_kbps, 2 => duration_ms, 3 => burst_hz, 4 => group_bytes, 5 => group_rate_kbps });
v2_message!(ProbeResult = reg::MSG_PROBE_RESULT,
    { 1 => bytes_sent, 2 => packets_sent, 3 => duration_ms, 4 => wire_packets_sent,
      5 => send_dropped });
v2_message!(CursorShape = reg::MSG_CURSOR_SHAPE,
    { 1 => serial, 2 => w, 3 => h, 4 => hot_x, 5 => hot_y, 6 => rgba },
    check |m| m.w > 0 && m.h > 0 && m.w <= CURSOR_SHAPE_MAX_SIDE && m.h <= CURSOR_SHAPE_MAX_SIDE
        && m.rgba.len() == m.w as usize * m.h as usize * 4);
v2_message!(CursorRenderMode = reg::MSG_CURSOR_RENDER, { 1 => client_draws });
v2_message!(AccessUpdate = reg::MSG_ACCESS_UPDATE, { 1 => grants, 2 => remaining_secs });
v2_message!(SessionCaps = reg::MSG_SESSION_CAPS,
    { 1 => compositor, 2 => host_caps, 3 => host_caps2, 4 => features });
v2_message!(AudioState = reg::MSG_AUDIO_STATE, { 1 => muted });
v2_message!(LaunchOutcome = reg::MSG_LAUNCH_OUTCOME,
    { 1 => kind, 2 => message, 3 => message_id, 4 => message_params },
    check |m| m.bounded());
v2_message!(PadSlots = reg::MSG_PAD_SLOTS, { 1 => slots });
v2_message!(StartStatus = reg::MSG_START_STATUS, { 1 => stage, 2 => percent },
    check |m| m.percent.is_none_or(|p| p <= 100));
v2_message!(ShardPayloadChanged = reg::MSG_SHARD_PAYLOAD_CHANGED, { 1 => shard_payload });
v2_message!(ShardPayloadAck = reg::MSG_SHARD_PAYLOAD_ACK, { 1 => shard_payload });
v2_message!(ClockProbe = reg::MSG_CLOCK_PROBE, { 1 => t1_ns });
v2_message!(ClockEcho = reg::MSG_CLOCK_ECHO, { 1 => t1_ns, 2 => t2_ns, 3 => t3_ns });
v2_message!(PadIdentity = reg::MSG_PAD_IDENTITY,
    { 1 => pad, 2 => serial, 3 => replies, 4 => slot },
    check |m| m.slot < 4
        && m.serial.len() <= PAD_IDENTITY_SERIAL_MAX
        && m.replies.len() <= PAD_IDENTITY_REPLIES_MAX
        && unpack_identity_replies(&m.replies).is_some());
v2_message!(PadFeature = reg::MSG_PAD_FEATURE, { 1 => pad, 2 => data },
    check |m| !m.data.is_empty() && m.data.len() <= crate::quic::HID_REPORT_MAX);

/// `host → client`, before `ServerHello`, repeating: the host is still deciding, such as a
/// console approval of this device. `device` is the fingerprint the host lists such a request
/// under, whose device code its operator compares: the name of the record the certificate
/// belongs to, else the certificate's own. `None` for any other wait. `punktfunk/2` only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Pending {
    pub device: Option<[u8; 32]>,
}

v2_message!(Pending = reg::MSG_PENDING, { 1 => device });

/// Longest [`Redirect::addr`]: a host name (RFC 1035) or an IP literal.
pub const REDIRECT_ADDR_MAX: usize = 253;

/// Longest profile id on any wire or ABI: `char id[65]` on the C side.
pub const PROFILE_ID_MAX: usize = 64;

/// [`Redirect::pin`]: a SHA-256 fingerprint in hex.
pub const REDIRECT_PIN_LEN: usize = 64;

/// `host → client`, instead of `ServerHello`: the session runs on another host of this box.
/// The client dials `addr:port` with the same `ClientHello`, once; an empty `addr` is the
/// address it dialed. `pin` is that host's certificate fingerprint, which the box vouches for
/// over the connection the client already pinned, in the algorithm the client dialed the box
/// with; empty keeps the pin it dialed with. `rollover` answers a `ClientHello::rollover` as
/// `ServerHello::rollover` does: the box's ML-DSA-87 fingerprint, or empty.
/// `profile` is the id the host resolved, `seat_no` and `seat_name` the seat, and `occupant`
/// the device already there when this one joins a live session. To a browser, `port` is the
/// seat's browser plane and `cert_hash` its certificate's SHA-256, the hash the browser pins and
/// binds its credential to; empty to a native client. `punktfunk/2` only.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Redirect {
    pub addr: String,
    pub port: u16,
    pub profile: String,
    pub seat_no: u8,
    pub seat_name: String,
    pub occupant: String,
    pub pin: String,
    pub cert_hash: String,
    pub rollover: String,
}

/// `host → client`, instead of `ServerHello`: the host holds the pin this device offered in
/// `ClientHello::rollover`, and `pin` is the host's ML-DSA-87 fingerprint. The device
/// dials again with its ML-DSA-87 certificate, pinned to `pin`; that dial's answer is the
/// host's answer. Sent to an access-only hello the host grants, and to a P-256 certificate
/// whose record already moved to the offered pin. `punktfunk/2` only.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rollover {
    pub pin: [u8; 32],
}

// A frame with no pin reads as zeros, which is no fingerprint.
v2_message!(Rollover = reg::MSG_ROLLOVER, { 1 => pin }, check |m| m.pin != [0; 32]);

/// An empty value, or one SHA-256 in hex: [`Redirect::pin`], [`Redirect::cert_hash`],
/// [`Redirect::rollover`] and the pairing messages' `rollover`.
fn hex_or_empty(v: &str) -> bool {
    v.is_empty() || (v.len() == REDIRECT_PIN_LEN && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

v2_message!(Redirect = reg::MSG_REDIRECT,
    { 1 => addr, 2 => port, 3 => profile, 4 => seat_no, 5 => seat_name, 6 => occupant,
      7 => pin, 8 => cert_hash, 9 => rollover },
    check |m| m.port != 0 && m.addr.len() <= REDIRECT_ADDR_MAX
        && m.profile.len() <= PROFILE_ID_MAX && m.seat_name.len() <= HELLO_NAME_MAX
        && m.occupant.len() <= HELLO_NAME_MAX
        && hex_or_empty(&m.pin) && hex_or_empty(&m.cert_hash) && hex_or_empty(&m.rollover));

/// [`ProfileUnlock::kind`]: the account password as typed.
pub const UNLOCK_PASSWORD: u8 = 1;
/// [`ProfileUnlock::kind`]: a signature over [`unlock_signed_message`] from the device's unlock key.
pub const UNLOCK_KEY_PROOF: u8 = 2;
/// [`ProfileUnlock::enroll_alg`]: no key to enrol.
pub const ENROLL_NONE: u8 = 0;
/// [`ProfileUnlock::enroll_alg`]: ECDSA P-256 with SHA-256; the key is the 65-byte SEC1 point.
pub const ENROLL_P256: u8 = 1;
/// [`ProfileUnlock::enroll_alg`]: RSA 2048 PKCS#1 v1.5 with SHA-256; the key is a DER
/// `RSAPublicKey`.
pub const ENROLL_RSA2048: u8 = 2;
/// Longest password, in bytes.
pub const UNLOCK_PASSWORD_MAX: usize = 512;
/// Longest key-proof signature, in bytes.
pub const UNLOCK_SIGNATURE_MAX: usize = 1024;
/// Length of an [`ENROLL_P256`] key: `04 ‖ X ‖ Y`.
pub const ENROLL_P256_KEY_LEN: usize = 65;
/// Longest [`ENROLL_RSA2048`] key.
pub const ENROLL_RSA_KEY_MAX: usize = 600;

/// `client → host`, right after `ClientHello` on the first dial: what opens a profile on a
/// person's own account. A password, with the choice to stay signed in and optionally a key to
/// enrol, or a signature from an enrolled key. `secret` wipes on drop and `Debug` prints
/// lengths. [`Self::new`] and the decoder refuse one that fails [`Self::is_valid`].
pub struct ProfileUnlock {
    /// [`UNLOCK_PASSWORD`] or [`UNLOCK_KEY_PROOF`].
    pub kind: u8,
    /// The password as typed (UTF-8, never trimmed), or the signature.
    pub secret: Zeroizing<Vec<u8>>,
    /// Password only: remember this device for the profile.
    pub stay_signed_in: bool,
    /// Password only: `ENROLL_*` of `enroll_key`.
    pub enroll_alg: u8,
    /// Password only: the public key to enrol, empty with [`ENROLL_NONE`].
    pub enroll_key: Vec<u8>,
}

impl ProfileUnlock {
    /// An unlock, or `InvalidArg` when it breaks a bound of the wire. `secret` wipes either way.
    pub fn new(
        kind: u8,
        secret: Zeroizing<Vec<u8>>,
        stay_signed_in: bool,
        enroll_alg: u8,
        enroll_key: Vec<u8>,
    ) -> Result<Self> {
        let u = ProfileUnlock {
            kind,
            secret,
            stay_signed_in,
            enroll_alg,
            enroll_key,
        };
        if u.is_valid() {
            Ok(u)
        } else {
            Err(PunktfunkError::InvalidArg("bad ProfileUnlock"))
        }
    }

    /// Every bound the wire sets: the kind, the secret's length, a password's UTF-8 without
    /// NUL, and a key that matches its algorithm. A key proof carries nothing else.
    pub fn is_valid(&self) -> bool {
        let s = &self.secret;
        match self.kind {
            UNLOCK_PASSWORD => {
                (1..=UNLOCK_PASSWORD_MAX).contains(&s.len())
                    && !s.contains(&0)
                    && std::str::from_utf8(s).is_ok()
                    && match self.enroll_alg {
                        ENROLL_NONE => self.enroll_key.is_empty(),
                        ENROLL_P256 => {
                            self.enroll_key.len() == ENROLL_P256_KEY_LEN
                                && self.enroll_key[0] == 0x04
                        }
                        // A DER `RSAPublicKey` is a SEQUENCE.
                        ENROLL_RSA2048 => {
                            self.enroll_key.len() <= ENROLL_RSA_KEY_MAX
                                && self.enroll_key.first() == Some(&0x30)
                        }
                        _ => false,
                    }
            }
            UNLOCK_KEY_PROOF => {
                (1..=UNLOCK_SIGNATURE_MAX).contains(&s.len())
                    && !self.stay_signed_in
                    && self.enroll_alg == ENROLL_NONE
                    && self.enroll_key.is_empty()
            }
            _ => false,
        }
    }

    /// The whole frame, in a buffer that wipes on drop. Send this, never
    /// [`V2Message::encode_v2`], whose body copy is freed unwiped.
    pub fn encode(&self) -> Zeroizing<Vec<u8>> {
        let body = Zeroizing::new(self.fields().into_body());
        Zeroizing::new(super::field::frame(Self::TYPE, &body))
    }
}

impl std::fmt::Debug for ProfileUnlock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProfileUnlock")
            .field("kind", &self.kind)
            .field("secret_len", &self.secret.len())
            .field("stay_signed_in", &self.stay_signed_in)
            .field("enroll_alg", &self.enroll_alg)
            .field("enroll_key_len", &self.enroll_key.len())
            .finish()
    }
}

impl FieldValue for Zeroizing<Vec<u8>> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.bytes(tag, self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        Ok(Zeroizing::new(v.to_vec()))
    }
}

// `secret` is written last: a growing body then never reallocates away a copy of it.
v2_message!(ProfileUnlock = reg::MSG_PROFILE_UNLOCK,
    { 1 => kind, 3 => stay_signed_in, 4 => enroll_alg, 5 => enroll_key, 2 => secret },
    check ProfileUnlock::is_valid);

/// Length of [`unlock_signed_message`].
pub const UNLOCK_SIGNED_LEN: usize = 152;
/// First bytes of [`unlock_signed_message`].
pub const UNLOCK_SIGNED_LABEL: &[u8; 24] = b"punktfunk-seat-unlock-v1";

/// What a profile's unlock key signs, with SHA-256 as the digest:
/// `"punktfunk-seat-unlock-v1" ‖ challenge ‖ seat id ‖ device fingerprint ‖ box fingerprint`.
/// `seat_id` is the `SeatId`'s 32 lowercase hex characters; the fingerprints are the names of the
/// device and of the box: SHA-256 of each one's P-256 certificate, whichever certificate this
/// client now pins. `InvalidArg` for any other seat id.
pub fn unlock_signed_message(
    challenge: &[u8; 32],
    seat_id: &str,
    device_fp: &[u8; 32],
    box_fp: &[u8; 32],
) -> Result<[u8; UNLOCK_SIGNED_LEN]> {
    let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
    if seat_id.len() != 32 || !seat_id.bytes().all(hex) {
        return Err(PunktfunkError::InvalidArg(
            "seat id is not 32 lowercase hex",
        ));
    }
    let mut m = [0u8; UNLOCK_SIGNED_LEN];
    for (at, part) in [
        (0, &UNLOCK_SIGNED_LABEL[..]),
        (24, &challenge[..]),
        (56, seat_id.as_bytes()),
        (88, &device_fp[..]),
        (120, &box_fp[..]),
    ] {
        m[at..at + part.len()].copy_from_slice(part);
    }
    Ok(m)
}

/// Length of [`profile_unlock_signed_message`].
pub const PROFILE_UNLOCK_SIGNED_LEN: usize = 187;
/// First bytes of [`profile_unlock_signed_message`].
pub const PROFILE_UNLOCK_SIGNED_LABEL: &[u8; 27] = b"punktfunk-profile-unlock-v1";

/// What a locked profile's unlock key signs, with SHA-256 as the digest:
/// `"punktfunk-profile-unlock-v1" ‖ challenge ‖ profile id ‖ device fingerprint ‖ box
/// fingerprint`. The id is its ASCII, zero bytes after it to [`PROFILE_ID_MAX`]; the rest is
/// [`unlock_signed_message`]'s. `InvalidArg` for an id that is not 1 to 64 of `[A-Za-z0-9_-]`.
pub fn profile_unlock_signed_message(
    challenge: &[u8; 32],
    profile_id: &str,
    device_fp: &[u8; 32],
    box_fp: &[u8; 32],
) -> Result<[u8; PROFILE_UNLOCK_SIGNED_LEN]> {
    let ok = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
    if !(1..=PROFILE_ID_MAX).contains(&profile_id.len()) || !profile_id.bytes().all(ok) {
        return Err(PunktfunkError::InvalidArg(
            "profile id is not 1 to 64 of [A-Za-z0-9_-]",
        ));
    }
    let mut m = [0u8; PROFILE_UNLOCK_SIGNED_LEN];
    for (at, part) in [
        (0, &PROFILE_UNLOCK_SIGNED_LABEL[..]),
        (27, &challenge[..]),
        (59, profile_id.as_bytes()),
        (123, &device_fp[..]),
        (155, &box_fp[..]),
    ] {
        m[at..at + part.len()].copy_from_slice(part);
    }
    Ok(m)
}

v2_message!(ClipControl = reg::MSG_CLIP_CONTROL, { 1 => enabled, 2 => flags });
v2_message!(ClipState = reg::MSG_CLIP_STATE, { 1 => enabled, 2 => policy, 3 => reason });
v2_message!(ClipFetch = reg::MSG_CLIP_FETCH, { 1 => seq, 2 => file_index, 3 => mime },
    check |m| m.mime.len() <= CLIP_MAX_MIME);
v2_message!(ClipFetchHdr = reg::MSG_CLIP_FETCH_HDR, { 1 => status, 2 => total_size });
v2_message!(FilePut = reg::MSG_FILE_PUT,
    { 1 => send, 2 => count, 3 => size, 4 => rest, 5 => name },
    check |m| m.name.len() <= FILE_NAME_MAX);
v2_message!(FileAnswer = reg::MSG_FILE_ANSWER, { 1 => status, 2 => name, 3 => folder },
    check |m| m.name.len() <= 2 * FILE_NAME_MAX && m.folder.len() <= FILE_NAME_MAX);
v2_message!(FileAsk = reg::MSG_FILE_ASK,
    { 1 => ask, 2 => seq, 3 => what, 4 => path, 5 => offset },
    check |m| m.path.len() <= FILE_NAME_MAX);
v2_message!(FileTell = reg::MSG_FILE_TELL, { 1 => ask, 2 => status, 3 => size });
v2_message!(FileEntry = reg::MSG_FILE_ENTRY, { 1 => name, 2 => kind, 3 => size, 4 => modified },
    check |m| m.name.len() <= FILE_NAME_MAX);
v2_message!(DragAsk = reg::MSG_DRAG_ASK,
    { 1 => ask, 2 => x, 3 => y, 4 => width, 5 => height, 6 => screen },
    check |m| m.width <= 0xFFFF && m.height <= 0xFFFF && m.x <= m.width && m.y <= m.height);
v2_message!(DragFiles = reg::MSG_DRAG_FILES, { 1 => ask, 2 => seq, 3 => count });
v2_message!(DragEnd = reg::MSG_DRAG_END, { 1 => ask, 2 => end });

/// The rate in force (1) and, when short of the ask, why (2). A reason this build does not
/// know reads as none: the ack still stands.
impl V2Message for BitrateChanged {
    const TYPE: u64 = reg::MSG_BITRATE_CHANGED;

    fn fields(&self) -> Fields {
        Fields::new()
            .u32(1, self.bitrate_kbps)
            .when(self.reason.is_some(), |f| {
                f.u8(2, self.reason.map_or(0, AckReason::to_wire))
            })
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        let (mut rate, mut reason) = (None, None);
        let mut r = FieldReader::new(body);
        while let Some((tag, v)) = r.next_field()? {
            match tag {
                1 => set_once(&mut rate, u32_of(v)?)?,
                2 => set_once(&mut reason, u8_of(v)?)?,
                _ => {}
            }
        }
        Ok(BitrateChanged {
            bitrate_kbps: rate.unwrap_or(0),
            reason: reason.and_then(AckReason::from_wire),
        })
    }
}

/// The offer's sequence (1) and one field per format (2, repeated): `mime ‖ size_hint u64`,
/// the mime's length implied by the field's.
impl V2Message for ClipOffer {
    const TYPE: u64 = reg::MSG_CLIP_OFFER;

    fn fields(&self) -> Fields {
        self.kinds
            .iter()
            .take(CLIP_MAX_KINDS)
            .fold(Fields::new().u32(1, self.seq), |f, k| {
                let mime = &k.mime.as_bytes()[..k.mime.len().min(CLIP_MAX_MIME)];
                let mut v = mime.to_vec();
                v.extend_from_slice(&k.size_hint.to_le_bytes());
                f.bytes(2, &v)
            })
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        let mut seq = None;
        let mut kinds = Vec::new();
        let mut r = FieldReader::new(body);
        while let Some((tag, v)) = r.next_field()? {
            match tag {
                1 => set_once(&mut seq, u32_of(v)?)?,
                2 => {
                    if kinds.len() == CLIP_MAX_KINDS || v.len() < 8 || v.len() - 8 > CLIP_MAX_MIME {
                        return Err(PunktfunkError::InvalidArg("bad ClipOffer kind"));
                    }
                    let (mime, size) = v.split_at(v.len() - 8);
                    kinds.push(ClipKind {
                        mime: String::from_utf8_lossy(mime).into_owned(),
                        size_hint: u64::from_le_bytes(size.try_into().unwrap()),
                    });
                }
                _ => {}
            }
        }
        Ok(ClipOffer {
            seq: seq.unwrap_or(0),
            kinds,
        })
    }
}

/// `host → client`, at the session's start and before the first packet of epoch `epoch`:
/// what the video stream is from there on, and the host's end of the path. The receiver
/// holds frames of an epoch it has no config for. A host fact of `0` means its OS did not
/// say.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StreamConfig {
    /// The video stream this config is for: 0 the first screen, then the one each further
    /// screen rides ([`ScreenLayout`]). Epochs count per stream.
    pub stream: u8,
    pub epoch: u8,
    pub mode: Mode,
    /// A byte no codec has reads as [`Codec::H265`] ([`Codec::from_peer_bit`]).
    pub codec: Codec,
    pub bit_depth: u8,
    /// CICP `[primaries, transfer, matrix, full_range]`.
    pub color: [u8; 4],
    pub chroma_format: u8,
    /// `IFACE_KIND_*` of the host's interface.
    pub host_iface_kind: u8,
    pub host_link_mbps: u32,
    /// The host data socket's granted send buffer.
    pub host_sndbuf_kb: u32,
    /// What the host's operator pinned with `PUNKTFUNK_DELIVERY`: `0` nothing, then auto,
    /// wake, burst, smooth, capped.
    pub host_forced_shape: u8,
    /// The size the epoch encodes at when the host scales `mode` down for the client's view.
    /// `None` encodes `mode`, as an older host always does.
    pub picture: Option<(u32, u32)>,
}

v2_message!(StreamConfig = reg::MSG_STREAM_CONFIG,
    { 1 => epoch, 2 => mode, 3 => codec, 4 => bit_depth, 5 => color, 6 => chroma_format,
      7 => host_iface_kind, 8 => host_link_mbps, 9 => host_sndbuf_kb, 10 => host_forced_shape,
      11 => stream, 12 => picture }, exact 13 => mode,
    check |m| m.mode.in_reach() && crate::config::picture_in_reach(m.picture));

/// Screens one session carries at most, the first included.
pub const SCREENS_MAX: usize = 4;
/// Bytes of one [`Screen`] on the wire.
const SCREEN_LEN: usize = 20;
/// Bytes of one screen's view on the wire ([`screen_views`]).
const SCREEN_VIEW_LEN: usize = 12;
/// Bytes of one screen's area and panel size on the wire ([`screen_areas`]).
const SCREEN_AREA_LEN: usize = 24;

/// A further screen's rect in screen 0's pixels, screen 0's top-left at 0,0: both edges, where
/// a record's `x`/`y` give the one nearer screen 0.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScreenArea {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// One screen of a session. In a `ClientHello` or [`Screens`] it is a monitor the client shows,
/// placed in the client's pixels beside screen 0; in a [`ScreenLayout`], a display the host
/// built, placed on the host's desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Screen {
    /// 0 is the screen `Hello.mode` describes.
    pub index: u8,
    /// The video stream it rides ([`crate::packet::screen_stream`]); 0 in an ask.
    pub stream: u8,
    pub mode: Mode,
    /// Top-left of the screen.
    pub x: i32,
    pub y: i32,
    /// The client's primary monitor.
    pub primary: bool,
    /// In an ask, the size the client shows this screen at when smaller than `mode`: the host
    /// scales the picture to it before encoding. It rides beside the records
    /// ([`screen_views`]); screen 0's is the hello's or the `Reconfigure`'s. A layout says none.
    pub view: Option<(u32, u32)>,
    /// In an ask, where a further screen sits ([`ScreenArea`]). It rides beside the records
    /// ([`screen_areas`]); a client that sends none leaves the host to read it off them.
    pub area: Option<ScreenArea>,
    /// In an ask, the size a further screen's picture has on the client's glass, in
    /// millimetres, width then height, beside the records ([`screen_areas`]). Screen 0's is the
    /// hello's.
    pub panel_mm: Option<(u16, u16)>,
}

/// `index u8 ‖ stream u8 ‖ flags u8 ‖ 0 ‖ width u16 ‖ height u16 ‖ refresh u16 ‖ milli i16 ‖
/// x i32 ‖ y i32` per screen, at most [`SCREENS_MAX`], as one value. `milli` is the exact rate
/// in millihertz less `refresh` whole hertz: `-60` for 59.94 Hz, `0` for a whole rate.
impl FieldValue for Vec<Screen> {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        let mut b = Vec::with_capacity(self.len() * SCREEN_LEN);
        for s in self.iter().take(SCREENS_MAX) {
            let dim = |v: u32| (v.min(u32::from(u16::MAX)) as u16).to_le_bytes();
            let hz = s.mode.refresh_hz.min(u32::from(u16::MAX));
            // Within half a hertz of `hz`, or 0 once `hz` was clamped.
            let milli = i64::from(s.mode.millihz()) - i64::from(hz) * 1000;
            let milli = i16::try_from(milli).unwrap_or(0);
            b.extend_from_slice(&[s.index, s.stream, u8::from(s.primary), 0]);
            b.extend_from_slice(&dim(s.mode.width));
            b.extend_from_slice(&dim(s.mode.height));
            b.extend_from_slice(&dim(hz));
            b.extend_from_slice(&milli.to_le_bytes());
            b.extend_from_slice(&s.x.to_le_bytes());
            b.extend_from_slice(&s.y.to_le_bytes());
        }
        f.bytes(tag, &b)
    }
    fn get(v: &[u8]) -> Result<Self> {
        if v.len() % SCREEN_LEN != 0 || v.len() / SCREEN_LEN > SCREENS_MAX {
            return Err(PunktfunkError::InvalidArg("bad screen list"));
        }
        Ok(v.chunks_exact(SCREEN_LEN)
            .map(|r| {
                let u16_at = |o: usize| u32::from(u16::from_le_bytes([r[o], r[o + 1]]));
                let i32_at = |o: usize| i32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
                let milli = i64::from(i16::from_le_bytes([r[10], r[11]]));
                let mhz = i64::from(u16_at(8)) * 1000 + milli;
                let whole = Mode {
                    width: u16_at(4),
                    height: u16_at(6),
                    refresh_hz: u16_at(8),
                    refresh_mhz: 0,
                };
                Screen {
                    index: r[0],
                    stream: r[1],
                    primary: r[2] & 1 != 0,
                    mode: whole.stating(u32::try_from(mhz).unwrap_or(0)),
                    x: i32_at(12),
                    y: i32_at(16),
                    view: None,
                    area: None,
                    panel_mm: None,
                }
            })
            .collect())
    }
}

/// The views of `screens` past the first, as one value beside their records: `index u8 ‖ 0 u8×3
/// ‖ width u32 ‖ height u32` per screen that names one. `None` when none does, so a list without
/// views encodes as it always has.
pub(crate) fn screen_views(screens: &[Screen]) -> Option<Vec<u8>> {
    let mut b = Vec::new();
    for s in screens.iter().take(SCREENS_MAX).filter(|s| s.index > 0) {
        if let Some((w, h)) = s.view.filter(|&(w, h)| w > 0 && h > 0) {
            b.extend_from_slice(&[s.index, 0, 0, 0]);
            b.extend_from_slice(&w.to_le_bytes());
            b.extend_from_slice(&h.to_le_bytes());
        }
    }
    (!b.is_empty()).then_some(b)
}

/// Each view a [`screen_views`] value `v` names, onto the screens of its index. A torn or
/// over-long value names none, and an entry for screen 0 is skipped.
pub(crate) fn read_screen_views(screens: &mut [Screen], v: &[u8]) {
    if v.len() % SCREEN_VIEW_LEN != 0 || v.len() / SCREEN_VIEW_LEN > SCREENS_MAX {
        return;
    }
    for r in v.chunks_exact(SCREEN_VIEW_LEN) {
        let u32_at = |o: usize| u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
        let view = Some((u32_at(4), u32_at(8))).filter(|&(w, h)| w > 0 && h > 0);
        for s in screens
            .iter_mut()
            .filter(|s| s.index == r[0] && s.index > 0)
        {
            s.view = view;
        }
    }
}

/// The areas and panel sizes of `screens` past the first, as one value beside their records:
/// `index u8 ‖ 0 u8×3 ‖ x i32 ‖ y i32 ‖ width u32 ‖ height u32 ‖ width_mm u16 ‖ height_mm u16`
/// per screen that names either, zero for the one it leaves out. `None` when none does, so a
/// list without them encodes as it always has.
pub(crate) fn screen_areas(screens: &[Screen]) -> Option<Vec<u8>> {
    let mut b = Vec::new();
    for s in screens.iter().take(SCREENS_MAX).filter(|s| s.index > 0) {
        let area = s.area.filter(|a| a.width > 0 && a.height > 0);
        let mm = s.panel_mm.filter(|&(w, h)| w > 0 && h > 0);
        if area.is_none() && mm.is_none() {
            continue;
        }
        let a = area.unwrap_or_default();
        let (w_mm, h_mm) = mm.unwrap_or_default();
        b.extend_from_slice(&[s.index, 0, 0, 0]);
        b.extend_from_slice(&a.x.to_le_bytes());
        b.extend_from_slice(&a.y.to_le_bytes());
        b.extend_from_slice(&a.width.to_le_bytes());
        b.extend_from_slice(&a.height.to_le_bytes());
        b.extend_from_slice(&w_mm.to_le_bytes());
        b.extend_from_slice(&h_mm.to_le_bytes());
    }
    (!b.is_empty()).then_some(b)
}

/// Each area and panel size a [`screen_areas`] value `v` names, onto the screens of its index.
/// A torn or over-long value names none, and an entry for screen 0 is skipped.
pub(crate) fn read_screen_areas(screens: &mut [Screen], v: &[u8]) {
    if v.len() % SCREEN_AREA_LEN != 0 || v.len() / SCREEN_AREA_LEN > SCREENS_MAX {
        return;
    }
    for r in v.chunks_exact(SCREEN_AREA_LEN) {
        let u32_at = |o: usize| u32::from_le_bytes([r[o], r[o + 1], r[o + 2], r[o + 3]]);
        let u16_at = |o: usize| u16::from_le_bytes([r[o], r[o + 1]]);
        let area = ScreenArea {
            x: u32_at(4) as i32,
            y: u32_at(8) as i32,
            width: u32_at(12),
            height: u32_at(16),
        };
        let area = Some(area).filter(|a| a.width > 0 && a.height > 0);
        let mm = Some((u16_at(20), u16_at(22))).filter(|&(w, h)| w > 0 && h > 0);
        for s in screens
            .iter_mut()
            .filter(|s| s.index == r[0] && s.index > 0)
        {
            s.area = area;
            s.panel_mm = mm;
        }
    }
}

/// `host → client`, before the first packet of any stream past the first and after every
/// change: each screen the host built, screen 0 included. A screen the host could not build
/// is absent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScreenLayout {
    pub screens: Vec<Screen>,
}

v2_message!(ScreenLayout = reg::MSG_SCREEN_LAYOUT, { 1 => screens });

/// `client → host`: every screen the client shows now, screen 0 first. Screen 0's mode still
/// moves by `Reconfigure`; this adds, drops and resizes the others. Their views ride as field
/// 2, their areas and panel sizes as field 3.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Screens {
    pub screens: Vec<Screen>,
}

impl V2Message for Screens {
    const TYPE: u64 = reg::MSG_SCREENS;

    fn fields(&self) -> Fields {
        let views = screen_views(&self.screens);
        let areas = screen_areas(&self.screens);
        self.screens
            .put(Fields::new(), 1)
            .when(views.is_some(), |f| {
                f.bytes(2, views.as_deref().unwrap_or_default())
            })
            .when(areas.is_some(), |f| {
                f.bytes(3, areas.as_deref().unwrap_or_default())
            })
    }

    fn from_body(body: &[u8]) -> Result<Self> {
        let (mut screens, mut views, mut areas) = (None, None, None);
        let mut r = FieldReader::new(body);
        while let Some((tag, v)) = r.next_field()? {
            match tag {
                1 => set_once(&mut screens, <Vec<Screen> as FieldValue>::get(v)?)?,
                2 => set_once(&mut views, v)?,
                3 => set_once(&mut areas, v)?,
                _ => {}
            }
        }
        let mut screens = screens.unwrap_or_default();
        read_screen_views(&mut screens, views.unwrap_or_default());
        read_screen_areas(&mut screens, areas.unwrap_or_default());
        Ok(Screens { screens })
    }
}

impl StreamConfig {
    /// What a decoder for this epoch is built for.
    pub fn format(&self) -> VideoFormat {
        VideoFormat {
            codec: self.codec,
            bit_depth: self.bit_depth,
            color: ColorInfo::from_cicp(self.color),
            chroma_format: self.chroma_format,
        }
    }

    pub fn set_format(&mut self, f: VideoFormat) {
        self.codec = f.codec;
        self.bit_depth = f.bit_depth;
        self.color = f.color.cicp();
        self.chroma_format = f.chroma_format;
    }
}

/// `host → client`, before the first datagram of epoch `epoch` on audio stream `stream`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AudioConfig {
    pub stream: u8,
    pub epoch: u8,
    /// `AUDIO_CODEC_*`.
    pub codec: u8,
    pub rate_hz: u32,
    pub bits: u8,
    pub channels: u8,
    pub layout: u8,
    pub frame_us: u16,
    /// Each datagram carries the previous frame too.
    pub redundant: bool,
    /// The first audio `seq` under this config. The datagram carries no epoch, so this anchors it.
    pub first_seq: u32,
}

v2_message!(AudioConfig = reg::MSG_AUDIO_CONFIG,
    { 1 => stream, 2 => epoch, 3 => codec, 4 => rate_hz, 5 => bits, 6 => channels, 7 => layout,
      8 => frame_us, 9 => redundant, 10 => first_seq });

/// `client → host`, in a pad session: `true` asks for the host's sound, `false` stops it. The
/// newest one counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioWanted {
    pub wanted: bool,
}

v2_message!(AudioWanted = reg::MSG_AUDIO_WANTED, { 1 => wanted });

/// `client → host`: `true` stops the video of every screen, `false` starts it again with a
/// keyframe. The newest one counts, and a session starts with its video on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoPause {
    pub paused: bool,
}

v2_message!(VideoPause = reg::MSG_VIDEO_PAUSE, { 1 => paused });

impl FieldValue for [u8; 4] {
    fn put(&self, f: Fields, tag: u64) -> Fields {
        f.bytes(tag, self)
    }
    fn get(v: &[u8]) -> Result<Self> {
        v.try_into()
            .map_err(|_| PunktfunkError::InvalidArg("4-byte field of another length"))
    }
}

/// One input edge as a control-stream frame: the event's own encoding is the body.
pub fn encode_input_event(ev: &crate::input::InputEvent) -> Vec<u8> {
    super::field::frame(reg::MSG_INPUT_EVENT, &ev.encode())
}

/// The event an input-edge frame carries; `None` for another type or a bad event.
pub fn decode_input_event(ty: u64, body: &[u8]) -> Option<crate::input::InputEvent> {
    (ty == reg::MSG_INPUT_EVENT)
        .then(|| crate::input::InputEvent::decode(body))
        .flatten()
}

/// Decode a body of message type `M`, checking the frame type first.
pub fn decode<M: V2Message>(ty: u64, body: &[u8]) -> Result<M> {
    if ty != M::TYPE {
        return Err(PunktfunkError::InvalidArg("frame of another type"));
    }
    M::from_body(body)
}

/// Hands `$m!` the type of every message a [`reg::FRAMES`] entry names, as paths. The input
/// event has its own decoder and the retired phase report has no reader, so neither is listed.
/// A frame type with no message here fails the core build.
#[doc(hidden)]
#[macro_export]
macro_rules! typed_v2_messages {
    ($m:ident) => {
        $m!(
            $crate::quic::v2::hello::ClientHello,
            $crate::quic::v2::hello::ServerHello,
            $crate::quic::v2::hello::Ready,
            $crate::quic::v2::msg::Pending,
            $crate::quic::v2::msg::Redirect,
            $crate::quic::Refused,
            $crate::quic::v2::msg::ProfileUnlock,
            $crate::quic::v2::msg::Rollover,
            $crate::quic::v2::hello::PadHello,
            $crate::quic::PairRequest,
            $crate::quic::PairChallenge,
            $crate::quic::PairProof,
            $crate::quic::PairResult,
            $crate::quic::AuthChallenge,
            $crate::quic::AuthResponse,
            $crate::quic::Reconfigure,
            $crate::quic::Reconfigured,
            $crate::quic::v2::msg::StreamConfig,
            $crate::quic::v2::msg::AudioConfig,
            $crate::quic::SetBitrate,
            $crate::quic::BitrateChanged,
            $crate::quic::PipelineGap,
            $crate::quic::v2::msg::ScreenLayout,
            $crate::quic::v2::msg::Screens,
            $crate::quic::ProbeShaped,
            $crate::quic::ProbeResult,
            $crate::quic::CursorShape,
            $crate::quic::CursorRenderMode,
            $crate::quic::AccessUpdate,
            $crate::quic::SessionCaps,
            $crate::quic::RateLine,
            $crate::quic::HostLoad,
            $crate::quic::v2::msg::AudioWanted,
            $crate::quic::v2::msg::VideoPause,
            $crate::quic::AudioState,
            $crate::quic::LaunchOutcome,
            $crate::quic::PadSlots,
            $crate::quic::StartStatus,
            $crate::quic::ShardPayloadChanged,
            $crate::quic::ShardPayloadAck,
            $crate::quic::ClockProbe,
            $crate::quic::ClockEcho,
            $crate::quic::ClipControl,
            $crate::quic::ClipState,
            $crate::quic::ClipOffer,
            $crate::quic::ClipFetch,
            $crate::quic::ClipFetchHdr,
            $crate::quic::FilePut,
            $crate::quic::FileAnswer,
            $crate::quic::FileAsk,
            $crate::quic::FileTell,
            $crate::quic::FileEntry,
            $crate::quic::DragAsk,
            $crate::quic::DragFiles,
            $crate::quic::DragEnd,
            $crate::quic::PadIdentity,
            $crate::quic::PadFeature,
        );
    };
}

macro_rules! typed {
    ($($t:ty),* $(,)?) => {
        const TYPED: &[u64] = &[$(<$t as V2Message>::TYPE),*];
    };
}
crate::typed_v2_messages!(typed);

// A frame type in reg::FRAMES fails this build until typed_v2_messages! names its message.
const _: () = {
    let mut i = 0;
    while i < reg::FRAMES.len() {
        let ty = reg::FRAMES[i].1;
        let mut known = ty == reg::MSG_INPUT_EVENT || ty == reg::MSG_PHASE_REPORT;
        let mut j = 0;
        while j < TYPED.len() {
            known |= TYPED[j] == ty;
            j += 1;
        }
        assert!(
            known,
            "a frame type in reg::FRAMES has no message in typed_v2_messages!"
        );
        i += 1;
    }
};

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<M: V2Message + PartialEq + std::fmt::Debug>(m: M) {
        let wire = m.encode_v2();
        let (ty, body, n) = split_frame(&wire, reg::max_body).unwrap().unwrap();
        assert_eq!(n, wire.len());
        assert_eq!(decode::<M>(ty, body).unwrap(), m);
    }

    #[test]
    fn a_pad_identity_out_of_bounds_does_not_decode() {
        let long = PadIdentity {
            serial: "S".repeat(PAD_IDENTITY_SERIAL_MAX + 1),
            ..Default::default()
        };
        let torn = PadIdentity {
            replies: vec![4, 1, 2],
            ..Default::default()
        };
        for bad in [long, torn] {
            let wire = bad.encode_v2();
            let (ty, body, _) = split_frame(&wire, reg::max_body).unwrap().unwrap();
            assert!(decode::<PadIdentity>(ty, body).is_err());
        }
    }

    #[test]
    fn a_start_status_past_whole_does_not_decode_and_a_new_stage_names_nothing() {
        let past = StartStatus {
            stage: StartStage::UpdatingSteam,
            percent: Some(101),
        };
        let wire = past.encode_v2();
        let (ty, body, _) = split_frame(&wire, reg::max_body).unwrap().unwrap();
        assert!(decode::<StartStatus>(ty, body).is_err());
        assert_eq!(StartStage::from_u8(200), StartStage::Starting);
    }

    /// Each reason keeps its code; a code no reason has keeps its rate. A cut-off line is
    /// refused, and a field from a newer host is skipped.
    #[test]
    fn a_rate_line_round_trips_with_any_code() {
        for (i, reason) in RateReason::ALL.into_iter().enumerate() {
            let line = RateLine {
                code: i as u8 + 1,
                bitrate_kbps: 94_000,
                loss_ppm: 40_000,
            };
            assert_eq!(line.reason(), Some(reason));
            round_trip(line);
        }
        for code in [0, 16, 255] {
            let line = RateLine {
                code,
                bitrate_kbps: 94_000,
                loss_ppm: 0,
            };
            assert_eq!(line.reason(), None);
            round_trip(line);
        }

        let line = RateLine {
            code: RateReason::Link as u8,
            bitrate_kbps: 94_000,
            loss_ppm: 0,
        };
        let body = line.fields().into_body();
        // Whole fields alone are a line that says less; a cut inside one is no line.
        for cut in 1..body.len() {
            let whole = [3, 9].contains(&cut);
            assert_eq!(RateLine::from_body(&body[..cut]).is_ok(), whole, "{cut}");
        }
        let longer = line.fields().bytes(9, &[7; 12]).into_body();
        assert_eq!(RateLine::from_body(&longer).unwrap(), line);
    }

    /// An unmeasured figure writes no tag, a field from a newer host is skipped, and a share past
    /// whole is refused as [`StartStatus`]'s is.
    #[test]
    fn a_host_load_carries_only_what_the_host_measured() {
        for (cpu_pct, gpu_pct) in [
            (Some(43), Some(97)),
            (Some(0), None),
            (None, Some(100)),
            (None, None),
        ] {
            round_trip(HostLoad { cpu_pct, gpu_pct });
        }
        let cpu = HostLoad {
            cpu_pct: Some(43),
            gpu_pct: None,
        };
        assert_eq!(cpu.encode_v2(), [0x2A, 0x03, 0x01, 0x01, 43]);
        let newer = cpu.fields().bytes(9, &[7; 12]).into_body();
        assert_eq!(HostLoad::from_body(&newer).unwrap(), cpu);
        let past = HostLoad {
            cpu_pct: Some(43),
            gpu_pct: Some(101),
        };
        assert!(HostLoad::from_body(&past.fields().into_body()).is_err());
    }

    /// A field from a newer client is skipped, and a body that names no answer asks for none.
    #[test]
    fn an_audio_ask_says_yes_or_no() {
        for wanted in [true, false] {
            round_trip(AudioWanted { wanted });
        }
        let on = AudioWanted { wanted: true };
        assert_eq!(on.encode_v2(), [0x3F, 0x03, 0x01, 0x01, 1]);
        let newer = on.fields().bytes(9, &[7; 12]).into_body();
        assert_eq!(AudioWanted::from_body(&newer).unwrap(), on);
        assert!(!AudioWanted::from_body(&[]).unwrap().wanted);
    }

    /// A field from a newer client is skipped, and a body that says nothing leaves video on.
    #[test]
    fn a_pause_stops_video_or_starts_it() {
        for paused in [true, false] {
            round_trip(VideoPause { paused });
        }
        let on = VideoPause { paused: true };
        // 0x60 is past the one-byte varints.
        assert_eq!(on.encode_v2(), [0x40, 0x60, 0x03, 0x01, 0x01, 1]);
        let newer = on.fields().bytes(9, &[7; 12]).into_body();
        assert_eq!(VideoPause::from_body(&newer).unwrap(), on);
        assert!(!VideoPause::from_body(&[]).unwrap().paused);
    }

    #[test]
    fn every_message_round_trips() {
        let mode = Mode {
            width: 3840,
            height: 2160,
            refresh_hz: 120,
            refresh_mhz: 0,
        };
        round_trip(PairRequest {
            name: "Living room TV".into(),
            spake_a: vec![1; 33],
            device_key: vec![2; 91],
            rollover: Some([0xc1; 32]),
            device_sig: vec![6; 104],
        });
        // The largest a browser sends: an ML-DSA-87 SPKI (2614 bytes) and its signature (4627).
        round_trip(PairRequest {
            name: "n".repeat(crate::quic::HELLO_NAME_MAX),
            spake_a: vec![1; 33],
            device_key: vec![2; 2614],
            rollover: Some([0xc1; 32]),
            device_sig: vec![6; 4627],
        });
        round_trip(PairChallenge {
            spake_b: vec![3; 33],
            confirm: [4; 32],
        });
        round_trip(PairProof { confirm: [5; 32] });
        round_trip(PadIdentity {
            pad: 3,
            serial: "FXA0000000001".into(),
            replies: pack_identity_replies([(&[0x01, 0x83, 0x00][..], &[0x01, 0x83, 0x1E][..])]),
            slot: 2,
        });
        round_trip(PadFeature {
            pad: 1,
            data: vec![0x01, 0x87, 0x03, 0x08, 0x07, 0x00],
        });
        round_trip(PairResult {
            ok: true,
            rollover: Some([0x4b; 32]),
            name: None,
            prove: None,
        });
        round_trip(PairResult {
            ok: true,
            rollover: None,
            name: Some([0x4e; 32]),
            prove: Some([0x50; 32]),
        });
        round_trip(Rollover { pin: [0x4b; 32] });
        round_trip(AuthChallenge { nonce: [6; 32] });
        round_trip(AuthResponse {
            device_key: vec![7; 91],
            signature: vec![8; 72],
        });
        round_trip(Refused {
            code: 0x67,
            reason: "update both".into(),
            ..Refused::default()
        });
        let worded = Refused {
            code: 0x68,
            reason: "x".repeat(REFUSED_REASON_MAX),
            ..Refused::default()
        }
        .worded(
            "close_monitor_missing",
            &[
                ("monitor", &"é".repeat(400)),
                ("monitors", &"é".repeat(400)),
                ("x", "y"),
            ],
        );
        assert_eq!(worded.reason_params.len(), REFUSED_PARAMS_MAX);
        assert!(worded.encode_v2().len() <= 1024);
        round_trip(worded);
        round_trip(Redirect {
            rollover: String::new(),
            addr: "couch-pc.local".into(),
            port: 9778,
            profile: "9a3f1c2b7e40".into(),
            seat_no: 1,
            seat_name: "Seat 1".into(),
            occupant: "Ben's Apple TV".into(),
            pin: "ab".repeat(32),
            cert_hash: "cd".repeat(32),
        });
        round_trip(Reconfigure {
            mode,
            exclude_codecs: 0,
            hdr: None,
            view: None,
            display_mm: DisplaySize::Kept,
            monitor_mm: DisplaySize::Kept,
        });
        round_trip(Reconfigure {
            mode,
            exclude_codecs: 0,
            hdr: None,
            view: Some((1920, 1080)),
            display_mm: DisplaySize::Mm(286, 179),
            monitor_mm: DisplaySize::Mm(929, 392),
        });
        round_trip(Reconfigure {
            mode,
            exclude_codecs: CODEC_HEVC | CODEC_AV1,
            hdr: None,
            view: None,
            display_mm: DisplaySize::Unknown,
            monitor_mm: DisplaySize::Unknown,
        });
        round_trip(Reconfigured {
            accepted: true,
            mode,
            exclude_codecs: 0,
            hdr: None,
        });
        round_trip(Reconfigured {
            accepted: false,
            mode,
            exclude_codecs: CODEC_HEVC,
            hdr: None,
        });
        for by_user in [None, Some(true)] {
            round_trip(SetBitrate {
                bitrate_kbps: 80_000,
                by_user,
            });
        }
        for reason in [None, Some(AckReason::Cadence), Some(AckReason::Pinned)] {
            round_trip(BitrateChanged {
                bitrate_kbps: 50_000,
                reason,
            });
        }
        round_trip(PipelineGap { gap_ms: 401 });
        round_trip(ProbeShaped {
            target_kbps: 100_000,
            duration_ms: 500,
            burst_hz: 60,
            group_bytes: 65_536,
            group_rate_kbps: 0,
        });
        round_trip(ProbeResult {
            bytes_sent: 1 << 33,
            packets_sent: 9,
            duration_ms: 500,
            wire_packets_sent: 9,
            send_dropped: 0,
        });
        round_trip(CursorShape {
            serial: 3,
            w: 2,
            h: 3,
            hot_x: 1,
            hot_y: 1,
            rgba: vec![0xAB; 24],
        });
        round_trip(CursorRenderMode { client_draws: true });
        round_trip(AccessUpdate {
            grants: GRANT_ALL,
            remaining_secs: 60,
        });
        round_trip(SessionCaps {
            compositor: CompositorPref::Kwin,
            host_caps: HOST_CAP_CURSOR | HOST_CAP_PEN,
            host_caps2: HOST_CAP2_TOUCH,
            features: FeatureSet::default()
                .with(reg::FEATURE_TOUCHPAD)
                .with(reg::FEATURE_LIVE_CAPS),
        });
        round_trip(AudioState { muted: true });
        round_trip(LaunchOutcome::new(
            LaunchOutcomeKind::Failed,
            "Gone in a second.",
        ));
        round_trip(PadSlots { slots: 0b101 });
        round_trip(StartStatus {
            stage: StartStage::UpdatingSteam,
            percent: Some(37),
        });
        round_trip(StartStatus {
            stage: StartStage::StartingSteam,
            percent: None,
        });
        round_trip(ClipControl {
            enabled: true,
            flags: CLIP_FLAG_FILES,
        });
        round_trip(ClipState {
            enabled: true,
            policy: CLIP_POLICY_TEXT,
            reason: CLIP_REASON_OK,
        });
        round_trip(ClipOffer {
            seq: 7,
            kinds: vec![
                ClipKind {
                    mime: "text/plain;charset=utf-8".into(),
                    size_hint: 12,
                },
                ClipKind {
                    mime: String::new(),
                    size_hint: 0,
                },
            ],
        });
        round_trip(ClipFetch {
            seq: 7,
            file_index: CLIP_FILE_INDEX_NONE,
            mime: "image/png".into(),
        });
        round_trip(ClipFetchHdr {
            status: CLIP_FETCH_OK,
            total_size: 1 << 40,
        });
        round_trip(FilePut {
            send: 3,
            count: 2,
            size: 5 << 30,
            rest: 6 << 30,
            name: "Photos/2026/ü.jpg".into(),
        });
        round_trip(FileAnswer {
            status: FILE_OK,
            name: "Photos (1)/2026/ü.jpg".into(),
            folder: "Downloads".into(),
        });
        round_trip(FileAsk {
            ask: 9,
            seq: 4,
            what: FILE_ASK_READ,
            path: "Photos/2026/ü.jpg".into(),
            offset: 5 << 30,
        });
        round_trip(FileTell {
            ask: 9,
            status: CLIP_FETCH_OK,
            size: 6 << 30,
        });
        round_trip(FileEntry {
            name: "ü.jpg".into(),
            kind: FILE_KIND_FILE,
            size: 5 << 30,
            modified: 1_798_000_000,
        });
        let long = FilePut {
            name: "x".repeat(FILE_NAME_MAX + 1),
            ..FilePut::default()
        };
        assert!(FilePut::from_body(&long.fields().into_body()).is_err());
        let left = DragAsk {
            ask: 3,
            screen: 1,
            x: 1919,
            y: 540,
            width: 1920,
            height: 1080,
        };
        round_trip(left);
        let outside = DragAsk { x: 1921, ..left };
        assert!(DragAsk::from_body(&outside.fields().into_body()).is_err());
        round_trip(DragFiles {
            ask: 3,
            seq: DRAG_SEQ | 7,
            count: 2,
        });
        round_trip(DragEnd {
            ask: 3,
            end: DRAG_TAKEN,
        });
        round_trip(StreamConfig {
            stream: 0,
            epoch: 4,
            mode,
            codec: Codec::Av1,
            bit_depth: 10,
            color: [9, 16, 9, 0],
            chroma_format: CHROMA_IDC_420,
            host_iface_kind: IFACE_KIND_ETHERNET,
            host_link_mbps: 2_500,
            host_sndbuf_kb: 4_096,
            host_forced_shape: 2,
            picture: Some((1920, 1080)),
        });
        round_trip(StreamConfig {
            stream: 2,
            epoch: 1,
            mode,
            ..Default::default()
        });
        let screens = vec![
            Screen {
                index: 0,
                stream: 0,
                mode,
                x: 0,
                y: 0,
                primary: true,
                view: None,
                ..Default::default()
            },
            Screen {
                index: 1,
                stream: 2,
                mode: Mode {
                    width: 2560,
                    height: 1440,
                    refresh_hz: 60,
                    refresh_mhz: 0,
                },
                x: -2560,
                y: -300,
                primary: false,
                view: None,
                ..Default::default()
            },
        ];
        round_trip(ScreenLayout {
            screens: screens.clone(),
        });
        round_trip(Screens {
            screens: screens.clone(),
        });
        let mut viewed = screens;
        viewed[1].view = Some((1280, 720));
        round_trip(Screens { screens: viewed });
        round_trip(AudioConfig {
            stream: 0,
            epoch: 1,
            codec: AUDIO_CODEC_PCM,
            rate_hz: 96_000,
            bits: 24,
            channels: 2,
            layout: 0,
            frame_us: 2000,
            redundant: false,
            first_seq: 7_000,
        });
    }

    /// The bytes on the wire are pinned: a change here is a wire change.
    #[test]
    fn golden_frames() {
        assert_eq!(
            SetBitrate {
                bitrate_kbps: 80_000,
                by_user: None,
            }
            .encode_v2(),
            [0x24, 0x06, 0x01, 0x04, 0x80, 0x38, 0x01, 0x00]
        );
        assert_eq!(
            SetBitrate {
                bitrate_kbps: 0,
                by_user: Some(true),
            }
            .encode_v2(),
            [0x24, 0x09, 0x01, 0x04, 0, 0, 0, 0, 0x02, 0x01, 0x01]
        );
        assert_eq!(
            RateLine {
                code: RateReason::LinkLoses as u8,
                bitrate_kbps: 80_000,
                loss_ppm: 40_000,
            }
            .encode_v2(),
            [
                0x3E, 0x0F, 0x01, 0x01, 0x05, 0x02, 0x04, 0x80, 0x38, 0x01, 0x00, 0x03, 0x04, 0x40,
                0x9C, 0x00, 0x00
            ]
        );
        assert_eq!(
            BitrateChanged {
                bitrate_kbps: 1,
                reason: Some(AckReason::Cadence)
            }
            .encode_v2(),
            [0x25, 0x09, 0x01, 0x04, 0x01, 0x00, 0x00, 0x00, 0x02, 0x01, 0x02]
        );
        assert_eq!(
            PairResult {
                ok: true,
                ..Default::default()
            }
            .encode_v2(),
            [0x13, 0x03, 0x01, 0x01, 0x01]
        );
        assert_eq!(
            SessionCaps {
                compositor: CompositorPref::Kwin,
                host_caps: HOST_CAP_CURSOR | HOST_CAP_PEN,
                host_caps2: HOST_CAP2_TOUCH,
                features: FeatureSet::default()
                    .with(reg::FEATURE_TOUCHPAD)
                    .with(reg::FEATURE_LIVE_CAPS),
            }
            .encode_v2(),
            [
                0x3D, 0x12, 0x01, 0x01, 0x01, 0x02, 0x01, 0x18, 0x03, 0x01, 0x02, 0x04, 0x07, 0x00,
                0x00, 0x00, 0x00, 0x00, 0x20, 0x10
            ]
        );
        assert_eq!(
            Redirect {
                rollover: String::new(),
                addr: String::new(),
                port: 9778,
                profile: "ab".into(),
                seat_no: 2,
                seat_name: String::new(),
                occupant: String::new(),
                pin: String::new(),
                cert_hash: String::new(),
            }
            .encode_v2(),
            [
                0x05, 0x17, 0x01, 0x00, 0x02, 0x02, 0x32, 0x26, 0x03, 0x02, 0x61, 0x62, 0x04, 0x01,
                0x02, 0x05, 0x00, 0x06, 0x00, 0x07, 0x00, 0x08, 0x00, 0x09, 0x00
            ]
        );
        assert_eq!(
            ScreenLayout {
                screens: vec![Screen {
                    index: 1,
                    stream: 2,
                    mode: Mode {
                        width: 1920,
                        height: 1080,
                        refresh_hz: 60,
                        refresh_mhz: 0,
                    },
                    x: 1920,
                    y: 0,
                    primary: false,
                    view: None,
                    ..Default::default()
                }],
            }
            .encode_v2(),
            [
                0x28, 0x16, 0x01, 0x14, 0x01, 0x02, 0x00, 0x00, 0x80, 0x07, 0x38, 0x04, 0x3C, 0x00,
                0x00, 0x00, 0x80, 0x07, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00
            ]
        );
        // A further screen's view rides as field 2; screen 0's and a layout's never do.
        let second = Screen {
            index: 1,
            mode: Mode {
                width: 2560,
                height: 1440,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            ..Default::default()
        };
        let mut screens = Screens {
            screens: vec![second],
        };
        let records = screens.encode_v2();
        assert_eq!(records[..4], [0x29, 0x16, 0x01, 0x14]);
        screens.screens[0].view = Some((1280, 720));
        let mut with_view = records.clone();
        with_view[1] = 0x24;
        with_view.extend([
            0x02, 0x0C, 0x01, 0, 0, 0, 0x00, 0x05, 0, 0, 0xD0, 0x02, 0, 0,
        ]);
        assert_eq!(screens.encode_v2(), with_view);
        let first = Screen {
            index: 0,
            view: Some((1280, 720)),
            ..second
        };
        assert_eq!(
            Screens {
                screens: vec![first]
            }
            .encode_v2()[1],
            0x16
        );
        let layout = ScreenLayout {
            screens: screens.screens.clone(),
        };
        assert_eq!(layout.encode_v2()[1], 0x16);
        let mut ask = Reconfigure {
            mode: Mode {
                width: 1920,
                height: 1080,
                refresh_hz: 60,
                refresh_mhz: 0,
            },
            ..Default::default()
        };
        let no_view = [
            0x20, 0x11, 0x01, 0x0C, 0x80, 0x07, 0x00, 0x00, 0x38, 0x04, 0x00, 0x00, 0x3C, 0x00,
            0x00, 0x00, 0x02, 0x01, 0x00,
        ];
        assert_eq!(ask.encode_v2(), no_view);
        ask.view = Some((1366, 768));
        let mut with_view = no_view.to_vec();
        with_view[1] = 0x1B;
        with_view.extend([0x03, 0x08, 0x56, 0x05, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00]);
        assert_eq!(ask.encode_v2(), with_view);
        ask.display_mm = DisplaySize::Mm(286, 179);
        let mut with_size = with_view.clone();
        with_size[1] = 0x21;
        with_size.extend([0x05, 0x04, 0x1E, 0x01, 0xB3, 0x00]);
        assert_eq!(ask.encode_v2(), with_size);
        ask.monitor_mm = DisplaySize::Mm(929, 392);
        let mut with_monitor = with_size.clone();
        with_monitor[1] = 0x27;
        with_monitor.extend([0x06, 0x04, 0xA1, 0x03, 0x88, 0x01]);
        assert_eq!(ask.encode_v2(), with_monitor);
    }

    /// A view of another length or with a zero axis reads as no view, never a failed message.
    /// A 59.94 Hz mode crosses every message that names one, and a whole rate adds no bytes.
    #[test]
    fn an_exact_rate_rides_beside_the_mode() {
        let exact = Mode::exact(3840, 2160, 59_940);
        let whole = Mode::exact(3840, 2160, 60_000);
        for mode in [exact, whole] {
            round_trip(Reconfigure {
                mode,
                exclude_codecs: 0,
                hdr: None,
                view: None,
                display_mm: DisplaySize::Kept,
                monitor_mm: DisplaySize::Kept,
            });
            round_trip(Reconfigured {
                accepted: true,
                mode,
                exclude_codecs: 0,
                hdr: None,
            });
            round_trip(StreamConfig {
                mode,
                ..StreamConfig::default()
            });
            round_trip(Screens {
                screens: vec![Screen {
                    mode,
                    ..Screen::default()
                }],
            });
        }
        let ask = |mode| {
            Reconfigure {
                mode,
                exclude_codecs: 0,
                hdr: None,
                view: None,
                display_mm: DisplaySize::Kept,
                monitor_mm: DisplaySize::Kept,
            }
            .fields()
            .into_body()
        };
        // Tag 4, four bytes of millihertz.
        assert_eq!(ask(exact).len(), ask(whole).len() + 6);
    }

    /// An epoch's codec byte that no codec has, two bits and none included, decodes as HEVC.
    #[test]
    fn an_unknown_epoch_codec_reads_as_hevc() {
        let mode = Mode::exact(1920, 1080, 60_000);
        for byte in [0x00, CODEC_H264 | CODEC_HEVC, 0x10, 0xFF] {
            let body = mode.put(Fields::new(), 2).u8(3, byte).into_body();
            let read = StreamConfig::from_body(&body).unwrap();
            assert_eq!(read.codec, Codec::H265, "{byte:#04x}");
        }
        let body = mode.put(Fields::new(), 2).u8(3, CODEC_AV1).into_body();
        assert_eq!(StreamConfig::from_body(&body).unwrap().codec, Codec::Av1);
    }

    /// A peer that predates the tag reads the whole rate; a rate that is not the mode's
    /// fraction states nothing.
    #[test]
    fn an_exact_rate_is_only_a_fraction_of_the_mode() {
        let whole = Mode::exact(1920, 1080, 60_000);
        let body = |mhz: Option<u32>| {
            let f = whole.put(Fields::new(), 1);
            mhz.map_or(f.clone(), |v| f.u32(4, v)).into_body()
        };
        let read = |mhz| Reconfigure::from_body(&body(mhz)).unwrap().mode;
        assert_eq!(read(None), whole);
        assert_eq!(read(Some(59_940)), Mode::exact(1920, 1080, 59_940));
        assert_eq!(read(Some(119_880)), whole);
        assert_eq!(read(Some(0)), whole);
        let short = whole.put(Fields::new(), 1).bytes(4, &[1, 2, 3, 4, 5]);
        assert_eq!(
            Reconfigure::from_body(&short.into_body()).unwrap().mode,
            whole
        );
    }

    /// A screen's fraction sits in the two bytes after its whole rate; out of range is whole.
    #[test]
    fn a_screen_record_keeps_its_fraction() {
        let screen = Screen {
            mode: Mode::exact(2560, 1440, 143_856),
            ..Screen::default()
        };
        let wire = vec![screen].put(Fields::new(), 1).into_body();
        let record = &wire[wire.len() - SCREEN_LEN..];
        assert_eq!(&record[8..12], &[144, 0, 0x70, 0xFF], "144 Hz less 144 mHz");
        let mut far = record.to_vec();
        far[10..12].copy_from_slice(&900i16.to_le_bytes());
        let read = <Vec<Screen> as FieldValue>::get(&far).unwrap();
        assert_eq!(read[0].mode, Mode::exact(2560, 1440, 144_000));
    }

    #[test]
    fn a_bad_view_reads_as_none() {
        let read = |v: &[u8]| Reconfigure::from_body(&Fields::new().bytes(3, v).into_body());
        assert_eq!(
            read(&[0x56, 5, 0, 0, 0, 3, 0, 0]).unwrap().view,
            Some((1366, 768))
        );
        for bad in [&[][..], &[1, 0, 0, 0], &[0, 0, 0, 0, 0, 3, 0, 0], &[1; 12]] {
            assert_eq!(read(bad).unwrap().view, None, "{bad:?}");
        }
        let zero = Reconfigure {
            view: Some((0, 768)),
            ..Default::default()
        };
        assert_eq!(
            zero.fields().into_body(),
            Reconfigure::default().fields().into_body()
        );
    }

    /// A size with a zero side is glass of no known size; a value of another length, like no
    /// value, keeps the size the host holds.
    #[test]
    fn a_size_on_glass_reads_as_kept_unknown_or_a_size() {
        let read = |v: &[u8]| Reconfigure::from_body(&Fields::new().bytes(5, v).into_body());
        let size = |v: &[u8]| read(v).unwrap().display_mm;
        assert_eq!(size(&[0x1E, 1, 0xB3, 0]), DisplaySize::Mm(286, 179));
        for unknown in [&[0, 0, 0, 0][..], &[0, 0, 0xB3, 0], &[0x1E, 1, 0, 0]] {
            assert_eq!(size(unknown), DisplaySize::Unknown, "{unknown:?}");
        }
        for kept in [&[][..], &[1, 0], &[1; 8]] {
            assert_eq!(size(kept), DisplaySize::Kept, "{kept:?}");
        }
        assert_eq!(Reconfigure::default().display_mm, DisplaySize::Kept);
        let unknown = Reconfigure {
            display_mm: DisplaySize::changed(Some((286, 0))),
            ..Default::default()
        };
        assert_eq!(read(&[0; 4]).unwrap(), unknown);
        assert_ne!(
            unknown.fields().into_body(),
            Reconfigure::default().fields().into_body()
        );
    }

    /// An HDR ask rides tag 7 and its answer echoes it on tag 5. A mode switch carries
    /// neither, so its bytes are the ones a host without the ask reads.
    #[test]
    fn an_hdr_ask_and_its_echo_cross_the_wire() {
        let mode = Mode::exact(1920, 1080, 60_000);
        for hdr in [Some(false), Some(true)] {
            round_trip(Reconfigure {
                mode,
                hdr,
                ..Default::default()
            });
            for accepted in [false, true] {
                round_trip(Reconfigured {
                    accepted,
                    mode,
                    hdr,
                    ..Default::default()
                });
            }
        }
        let body = |hdr| {
            Reconfigure {
                mode,
                hdr,
                ..Default::default()
            }
            .fields()
            .into_body()
        };
        let switch = body(None);
        assert_eq!(body(Some(false))[switch.len()..], [0x07, 0x01, 0x00]);
        assert_eq!(body(Some(true))[switch.len()..], [0x07, 0x01, 0x01]);
        let echo = Reconfigured {
            accepted: true,
            mode,
            ..Default::default()
        };
        assert_eq!(
            Reconfigured::from_body(&echo.fields().into_body())
                .unwrap()
                .hdr,
            None
        );
    }

    /// The monitor's size rides tag 6 as the picture's rides tag 5, each read alone.
    #[test]
    fn a_monitor_size_reads_beside_the_pictures() {
        let read = |tag, v: &[u8]| {
            Reconfigure::from_body(&Fields::new().bytes(tag, v).into_body()).unwrap()
        };
        let moved = read(6, &[0xA1, 3, 0x88, 1]);
        assert_eq!(moved.monitor_mm, DisplaySize::Mm(929, 392));
        assert_eq!(moved.display_mm, DisplaySize::Kept);
        assert_eq!(read(6, &[0; 4]).monitor_mm, DisplaySize::Unknown);
        assert_eq!(read(6, &[1, 0]).monitor_mm, DisplaySize::Kept);
        assert_eq!(read(5, &[0x1E, 1, 0xB3, 0]).monitor_mm, DisplaySize::Kept);
    }

    /// A screen list past [`SCREENS_MAX`] or with a torn record does not decode.
    #[test]
    fn a_bad_screen_list_does_not_decode() {
        let list = |n: usize| Fields::new().bytes(1, &vec![0u8; n]).into_body();
        let at_bound = Screens::from_body(&list(SCREEN_LEN * SCREENS_MAX)).unwrap();
        assert_eq!(at_bound.screens.len(), SCREENS_MAX);
        assert!(Screens::from_body(&list(SCREEN_LEN * (SCREENS_MAX + 1))).is_err());
        assert!(Screens::from_body(&list(SCREEN_LEN - 1)).is_err());
    }

    /// A torn or over-long view list reads as no views, and an entry for screen 0 or a zero
    /// axis as none for that screen; the screens decode either way.
    #[test]
    fn a_bad_view_list_reads_as_no_views() {
        let two = vec![
            Screen::default(),
            Screen {
                index: 1,
                ..Default::default()
            },
        ];
        let entry = |index: u8, w: u32| {
            let mut e = vec![index, 0, 0, 0];
            e.extend(w.to_le_bytes());
            e.extend(720u32.to_le_bytes());
            e
        };
        let read = |views: &[u8]| {
            let screens = Screens {
                screens: two.clone(),
            };
            let body = screens.fields().bytes(2, views).into_body();
            let s = Screens::from_body(&body)
                .expect("the screens decode")
                .screens;
            (s[0].view, s[1].view)
        };
        assert_eq!(read(&entry(1, 1280)), (None, Some((1280, 720))));
        assert_eq!(read(&entry(1, 1280)[..11]), (None, None), "torn");
        assert_eq!(read(&entry(1, 1280).repeat(SCREENS_MAX + 1)), (None, None));
        assert_eq!(read(&entry(0, 1280)), (None, None), "screen 0");
        assert_eq!(read(&entry(1, 0)), (None, None), "a zero axis");
    }

    /// Each further screen's area and panel size ride as field 3, either alone; screen 0's
    /// never ride. A list that names neither encodes byte for byte as before.
    #[test]
    fn screens_carry_each_further_screens_area_and_panel() {
        let area = |x: i32| ScreenArea {
            x,
            y: -300,
            width: 2560,
            height: 1440,
        };
        let screen = |index: u8| Screen {
            index,
            ..Default::default()
        };
        let sent = Screens {
            screens: vec![
                Screen {
                    area: Some(area(9)),
                    panel_mm: Some((600, 340)),
                    ..screen(0)
                },
                Screen {
                    area: Some(area(-2560)),
                    panel_mm: Some((597, 336)),
                    ..screen(1)
                },
                Screen {
                    area: Some(area(2560)),
                    ..screen(2)
                },
                Screen {
                    panel_mm: Some((302, 196)),
                    ..screen(3)
                },
            ],
        };
        let got = Screens::from_body(&sent.fields().into_body())
            .unwrap()
            .screens;
        let of = |s: &Screen| (s.area, s.panel_mm);
        assert_eq!(of(&got[0]), (None, None));
        assert_eq!(of(&got[1]), (Some(area(-2560)), Some((597, 336))));
        assert_eq!(of(&got[2]), (Some(area(2560)), None));
        assert_eq!(of(&got[3]), (None, Some((302, 196))));
        let bare = Screens {
            screens: (0..4).map(screen).collect(),
        };
        let records = |s: &Screens| s.screens.put(Fields::new(), 1).into_body();
        assert_eq!(bare.fields().into_body(), records(&bare));
        assert_eq!(records(&sent), records(&bare));
    }

    /// A torn or over-long area list names none, and an entry for screen 0 or with a zero side
    /// none for that screen; the screens decode either way.
    #[test]
    fn a_bad_area_list_reads_as_none() {
        let two = vec![
            Screen::default(),
            Screen {
                index: 1,
                ..Default::default()
            },
        ];
        let entry = |index: u8, width: u32, mm: u16| {
            let mut e = vec![index, 0, 0, 0];
            e.extend((-2560i32).to_le_bytes());
            e.extend(0i32.to_le_bytes());
            e.extend(width.to_le_bytes());
            e.extend(1440u32.to_le_bytes());
            e.extend(mm.to_le_bytes());
            e.extend(336u16.to_le_bytes());
            e
        };
        let read = |areas: &[u8]| {
            let screens = Screens {
                screens: two.clone(),
            };
            let body = screens.fields().bytes(3, areas).into_body();
            let s = Screens::from_body(&body)
                .expect("the screens decode")
                .screens;
            (s[1].area.map(|a| a.x), s[1].panel_mm)
        };
        assert_eq!(read(&entry(1, 2560, 597)), (Some(-2560), Some((597, 336))));
        assert_eq!(read(&entry(1, 2560, 597)[..23]), (None, None), "torn");
        assert_eq!(
            read(&entry(1, 2560, 597).repeat(SCREENS_MAX + 1)),
            (None, None)
        );
        assert_eq!(read(&entry(0, 2560, 597)), (None, None), "screen 0");
        assert_eq!(
            read(&entry(1, 0, 597)),
            (None, Some((597, 336))),
            "a zero width"
        );
        assert_eq!(
            read(&entry(1, 2560, 0)),
            (Some(-2560), None),
            "a zero millimetre"
        );
    }

    #[test]
    fn bounds_hold_on_decode() {
        let long = |n: usize| "x".repeat(n);
        let bad_name = PairRequest {
            name: long(HELLO_NAME_MAX + 1),
            spake_a: vec![],
            device_key: vec![],
            rollover: None,
            device_sig: Vec::new(),
        };
        assert!(PairRequest::from_body(&bad_name.fields().into_body()).is_err());
        let short_pin = Fields::new().bool(1, true).bytes(2, &[0x4b; 31]);
        assert!(PairResult::from_body(&short_pin.into_body()).is_err());
        assert!(Rollover::from_body(&Fields::new().into_body()).is_err());
        let bad_reason = Refused {
            code: 1,
            reason: long(REFUSED_REASON_MAX + 1),
            ..Refused::default()
        };
        assert!(Refused::from_body(&bad_reason.fields().into_body()).is_err());
        let nowhere = Redirect {
            port: 0,
            ..Redirect::default()
        };
        assert!(Redirect::from_body(&nowhere.fields().into_body()).is_err());
        let far = Redirect {
            addr: long(REDIRECT_ADDR_MAX + 1),
            port: 9778,
            ..Redirect::default()
        };
        assert!(Redirect::from_body(&far.fields().into_body()).is_err());
        let nobody = Redirect {
            port: 9778,
            profile: long(PROFILE_ID_MAX + 1),
            ..Redirect::default()
        };
        assert!(Redirect::from_body(&nobody.fields().into_body()).is_err());
        for pin in ["ab".repeat(31), "zz".repeat(32), "ab".repeat(33)] {
            let unpinnable = Redirect {
                port: 9778,
                pin: pin.clone(),
                ..Redirect::default()
            };
            assert!(Redirect::from_body(&unpinnable.fields().into_body()).is_err());
            let unhashable = Redirect {
                port: 9778,
                cert_hash: pin,
                ..Redirect::default()
            };
            assert!(Redirect::from_body(&unhashable.fields().into_body()).is_err());
        }
        let bad_cursor = CursorShape {
            serial: 1,
            w: CURSOR_SHAPE_MAX_SIDE + 1,
            h: 1,
            hot_x: 0,
            hot_y: 0,
            rgba: vec![0; (CURSOR_SHAPE_MAX_SIDE as usize + 1) * 4],
        };
        assert!(CursorShape::from_body(&bad_cursor.fields().into_body()).is_err());
        let short_rgba = CursorShape {
            rgba: vec![0; 3],
            w: 1,
            ..bad_cursor
        };
        assert!(CursorShape::from_body(&short_rgba.fields().into_body()).is_err());
        let many = ClipOffer {
            seq: 1,
            kinds: vec![],
        }
        .fields();
        let many = (0..=CLIP_MAX_KINDS).fold(many, |f, _| f.bytes(2, &[0; 8]));
        assert!(ClipOffer::from_body(&many.into_body()).is_err());
        assert!(decode::<SetBitrate>(reg::MSG_PIPELINE_GAP, &[]).is_err());
    }

    /// A host's mode past reach does not decode; a codec answer's zero mode does.
    #[test]
    fn a_host_mode_past_reach_does_not_decode() {
        let reached = Mode::exact(16_384, 16_384, 1_000_000_000);
        let far = Mode::exact(1 << 30, 1080, 60_000);
        let answer = |mode| Reconfigured {
            accepted: true,
            mode,
            exclude_codecs: 0,
            hdr: None,
        };
        round_trip(answer(reached));
        assert!(Reconfigured::from_body(&answer(far).fields().into_body()).is_err());
        round_trip(Reconfigured {
            accepted: false,
            mode: Mode::default(),
            exclude_codecs: CODEC_HEVC,
            hdr: None,
        });
        let config = |mode, picture| StreamConfig {
            mode,
            picture,
            ..StreamConfig::default()
        };
        round_trip(config(reached, Some((16_384, 16_384))));
        let far_config = config(far, None).fields().into_body();
        assert!(StreamConfig::from_body(&far_config).is_err());
        let far_picture = config(reached, Some((1 << 30, 1080))).fields().into_body();
        assert!(StreamConfig::from_body(&far_picture).is_err());
    }

    fn unlock(kind: u8, secret: &[u8], stay: bool, alg: u8, key: Vec<u8>) -> ProfileUnlock {
        ProfileUnlock {
            kind,
            secret: Zeroizing::new(secret.to_vec()),
            stay_signed_in: stay,
            enroll_alg: alg,
            enroll_key: key,
        }
    }

    fn decoded(u: &ProfileUnlock) -> Result<ProfileUnlock> {
        let wire = u.encode();
        let (ty, body, n) = split_frame(&wire, reg::max_body)?.expect("one whole frame");
        assert_eq!(n, wire.len());
        decode::<ProfileUnlock>(ty, body)
    }

    /// Both kinds cross the wire whole, a password untrimmed, and `Debug` names no secret byte.
    #[test]
    fn a_profile_unlock_round_trips_and_prints_lengths() {
        let mut p256 = vec![0x04];
        p256.extend_from_slice(&[7; 64]);
        for u in [
            unlock(UNLOCK_PASSWORD, b" pass word\t", true, ENROLL_P256, p256),
            unlock(
                UNLOCK_PASSWORD,
                "Grüße".as_bytes(),
                false,
                ENROLL_NONE,
                vec![],
            ),
            unlock(
                UNLOCK_PASSWORD,
                b"x",
                false,
                ENROLL_RSA2048,
                vec![0x30, 0x82],
            ),
            unlock(UNLOCK_KEY_PROOF, &[0x30; 72], false, ENROLL_NONE, vec![]),
        ] {
            let back = decoded(&u).unwrap();
            assert_eq!(back.kind, u.kind);
            assert_eq!(*back.secret, *u.secret);
            assert_eq!(back.stay_signed_in, u.stay_signed_in);
            assert_eq!(back.enroll_alg, u.enroll_alg);
            assert_eq!(back.enroll_key, u.enroll_key);
        }
        let shown = format!(
            "{:?}",
            unlock(UNLOCK_PASSWORD, b"sesame", false, ENROLL_NONE, vec![])
        );
        assert!(
            !shown.contains("sesame") && !shown.contains("115"),
            "{shown}"
        );
        assert!(shown.contains("secret_len: 6"), "{shown}");
    }

    /// Every kind, algorithm and length the contract does not name is refused, at each bound.
    #[test]
    fn a_profile_unlock_out_of_bounds_does_not_decode() {
        let p256 = |first: u8, len: usize| {
            let mut k = vec![first];
            k.resize(len, 7);
            k
        };
        let rsa = |len: usize| {
            let mut k = vec![0x30];
            k.resize(len, 1);
            k
        };
        let pw = |s: &[u8]| unlock(UNLOCK_PASSWORD, s, false, ENROLL_NONE, vec![]);
        let proof =
            |len: usize| unlock(UNLOCK_KEY_PROOF, &vec![1; len], false, ENROLL_NONE, vec![]);
        let enrol = |alg: u8, key: Vec<u8>| unlock(UNLOCK_PASSWORD, b"pw", false, alg, key);
        let fits = [
            pw(&[b'a'; UNLOCK_PASSWORD_MAX]),
            proof(1),
            proof(UNLOCK_SIGNATURE_MAX),
            enrol(ENROLL_P256, p256(0x04, ENROLL_P256_KEY_LEN)),
            enrol(ENROLL_RSA2048, rsa(ENROLL_RSA_KEY_MAX)),
        ];
        for u in &fits {
            assert!(decoded(u).is_ok(), "{u:?}");
        }
        let refused = [
            unlock(0, b"pw", false, ENROLL_NONE, vec![]),
            unlock(3, b"pw", false, ENROLL_NONE, vec![]),
            pw(b""),
            pw(&[b'a'; UNLOCK_PASSWORD_MAX + 1]),
            pw(&[0xff, 0xfe]),
            pw(b"p\0w"),
            proof(0),
            proof(UNLOCK_SIGNATURE_MAX + 1),
            unlock(UNLOCK_KEY_PROOF, b"sig", true, ENROLL_NONE, vec![]),
            unlock(UNLOCK_KEY_PROOF, b"sig", false, ENROLL_P256, p256(4, 65)),
            unlock(UNLOCK_KEY_PROOF, b"sig", false, ENROLL_NONE, vec![1]),
            enrol(ENROLL_NONE, vec![1]),
            enrol(3, rsa(10)),
            enrol(ENROLL_P256, p256(0x04, ENROLL_P256_KEY_LEN - 1)),
            enrol(ENROLL_P256, p256(0x04, ENROLL_P256_KEY_LEN + 1)),
            enrol(ENROLL_P256, p256(0x02, ENROLL_P256_KEY_LEN)),
            enrol(ENROLL_RSA2048, vec![]),
            enrol(ENROLL_RSA2048, rsa(ENROLL_RSA_KEY_MAX + 1)),
            enrol(ENROLL_RSA2048, vec![0x31; 270]),
        ];
        for u in &refused {
            assert!(decoded(u).is_err(), "{u:?}");
            let secret = Zeroizing::new(u.secret.to_vec());
            let key = u.enroll_key.clone();
            let made = ProfileUnlock::new(u.kind, secret, u.stay_signed_in, u.enroll_alg, key);
            assert!(made.is_err(), "{u:?}");
        }
        // A second secret, a field running past the body, and a body past the frame bound.
        let twice = pw(b"one").fields().bytes(2, b"two").into_body();
        assert!(ProfileUnlock::from_body(&twice).is_err());
        let mut torn = pw(b"pw").fields().into_body();
        torn.pop();
        assert!(ProfileUnlock::from_body(&torn).is_err());
        let huge = Fields::new()
            .bytes(9, &[0; 2048])
            .frame(reg::MSG_PROFILE_UNLOCK);
        assert!(split_frame(&huge, reg::max_body).is_err());
    }

    /// The contract's vector: SHA-256 of the 152 bytes.
    #[test]
    fn the_unlock_message_matches_the_contract_vector() {
        use sha2::Digest;
        let challenge: [u8; 32] = std::array::from_fn(|i| i as u8 + 1);
        let m = unlock_signed_message(
            &challenge,
            "0123456789abcdef0123456789abcdef",
            &[0xaa; 32],
            &[0xbb; 32],
        )
        .unwrap();
        assert_eq!(
            crate::fp::hex(&sha2::Sha256::digest(m).into()),
            "31de46821f3058729b14c3585ad13159085ecb0d18c87194a34b1bddc8ddc31a"
        );
        for bad in [
            "0123456789ABCDEF0123456789abcdef",
            "0123456789abcdef0123456789abcde",
            "0123456789abcdef0123456789abcdeg",
        ] {
            assert!(unlock_signed_message(&challenge, bad, &[0; 32], &[0; 32]).is_err());
        }
    }

    /// `clients/shared/profile-unlock-vectors.json`, which every client replays.
    #[test]
    fn the_unlock_messages_match_the_shared_vectors() {
        use sha2::Digest;
        let raw = include_str!("../../../../../../clients/shared/profile-unlock-vectors.json");
        let v: serde_json::Value = serde_json::from_str(raw).unwrap();
        let bytes = |s: &serde_json::Value| -> Vec<u8> {
            let s = s.as_str().unwrap();
            (0..s.len())
                .step_by(2)
                .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
                .collect()
        };
        let b32 = |s: &serde_json::Value| -> [u8; 32] { bytes(s).try_into().unwrap() };
        let build = |form: &str, c: &[u8; 32], id: &str, d: &[u8; 32], b: &[u8; 32]| match form {
            "seat" => unlock_signed_message(c, id, d, b).map(|m| m.to_vec()),
            "profile" => profile_unlock_signed_message(c, id, d, b).map(|m| m.to_vec()),
            form => panic!("form {form}"),
        };
        for case in v["messages"].as_array().unwrap() {
            let (name, form) = (&case["name"], case["form"].as_str().unwrap());
            let id = case[form].as_str().unwrap();
            let (c, d, b) = (
                b32(&case["challenge"]),
                b32(&case["device"]),
                b32(&case["box"]),
            );
            let m = build(form, &c, id, &d, &b).unwrap();
            if !case["message"].is_null() {
                assert_eq!(m, bytes(&case["message"]), "{name}");
            }
            let digest = crate::fp::hex(&sha2::Sha256::digest(&m).into());
            assert_eq!(digest, case["sha256"].as_str().unwrap(), "{name}");
        }
        for case in v["refused"].as_array().unwrap() {
            let form = case["form"].as_str().unwrap();
            let id = case["id"].as_str().unwrap();
            let built = build(form, &[1; 32], id, &[2; 32], &[3; 32]);
            assert!(built.is_err(), "{}", case["name"]);
        }
    }

    #[test]
    fn input_edges_carry_the_event_encoding() {
        let ev = crate::input::InputEvent {
            kind: crate::input::InputKind::KeyUp,
            _pad: [0; 3],
            code: 30,
            x: 0,
            y: 0,
            flags: 2,
        };
        let wire = encode_input_event(&ev);
        let (ty, body, _) = split_frame(&wire, reg::max_body).unwrap().unwrap();
        assert_eq!(decode_input_event(ty, body), Some(ev));
        assert_eq!(decode_input_event(reg::MSG_SET_BITRATE, body), None);
    }

    /// An unknown tag is skipped, an unknown ack reason reads as none, a repeat is refused.
    #[test]
    fn unknown_tags_skip_and_repeats_refuse() {
        let body = Fields::new()
            .u32(1, 9)
            .str(77, "from a newer peer")
            .u8(2, 200)
            .into_body();
        assert_eq!(
            BitrateChanged::from_body(&body).unwrap(),
            BitrateChanged {
                bitrate_kbps: 9,
                reason: None
            }
        );
        let twice = Fields::new().u32(1, 1).u32(1, 2).into_body();
        assert!(SetBitrate::from_body(&twice).is_err());
    }
}
