//! Every number on the `punktfunk/2` wire, in one file.
//!
//! Frame types, stream types, datagram kinds, feature bits, stream stop codes and the management
//! close code are allocated here, each with a doc line. A datagram's payload tag lives beside
//! its codec with a row in [`TAGS`], a message's field tags in the module named after it, and a
//! close code beside its user ([`crate::reject`] for refusals) with a row in `tests::codes`. Two
//! branches that take the same number then conflict in this file instead of on the wire. A
//! number is never reused for a second meaning: a peer that skips an unknown one cannot tell two
//! apart.
//!
//! `tests::every_number_is_tabled` fails until a new constant is in its table, and
//! `tests::numbers_are_unique` until it differs from its neighbours.

/// ALPN of this wire. `punktfunk/1` is `pkf1`.
pub const ALPN: &[u8] = b"pkf2";

/// TLS exporter label for the media secrets; the context is the session id. 32 bytes out
/// feed [`crate::crypto::MediaKeys::derive`].
pub const MEDIA_EXPORTER_LABEL: &[u8] = b"EXPORTER-punktfunk/2 media";

/// Bound on the body of a frame whose type this build does not know. The reader skips it, but
/// holds it first, so the bound is what one unknown frame can make the peer buffer.
pub const UNKNOWN_MAX_BODY: usize = 64 * 1024;

// Frame types. Handshake 0x01–0x0F, pairing 0x10–0x1F, session control 0x20–0x3F then
// 0x60–0x6F, clipboard 0x40–0x4F, input 0x50–0x5F. Never hand out 0x27, 0x2E, 0x2F, 0x36 or
// 0x37: clients up to 0.43 send them ([`super::dgram::RetiredFeedback`]).

/// `client → host`, first frame: everything the client knows about itself and its ask.
pub const MSG_CLIENT_HELLO: u64 = 0x01;
/// `host → client`: the session — its id, the features in force, the first stream config.
pub const MSG_SERVER_HELLO: u64 = 0x02;
/// `client → host`: decoder and reassembler exist; send the first frame.
pub const MSG_READY: u64 = 0x03;
/// `host → client`, before `ServerHello`: still deciding (console approval). Repeats.
pub const MSG_PENDING: u64 = 0x04;
/// `host → client`, instead of `ServerHello`: dial this address and port instead, pinned to
/// the certificate it names.
pub const MSG_REDIRECT: u64 = 0x05;
/// `host → client`: why the close that follows happens, as a code and a sentence.
pub const MSG_REFUSED: u64 = 0x06;
/// `client → host`, right after `ClientHello` on the first dial only: a profile's password or
/// key proof (`ProfileUnlock`). Never on the dial a `Redirect` sends.
pub const MSG_PROFILE_UNLOCK: u64 = 0x07;
/// `host → client`, instead of `ServerHello`: the host holds the pin the hello offered; dial
/// again with the ML-DSA-87 certificate (`Rollover`). Only a client of 0.49 or 0.50 offers one
/// and reads this; a later one dials with that certificate from the start.
pub const MSG_ROLLOVER: u64 = 0x08;
/// `client → host`, first frame, in place of `ClientHello` and with its fields: the client asks
/// for a pad session. A host that does not know the type fails the frame, so it never streams.
pub const MSG_PAD_HELLO: u64 = 0x09;

/// `client → host`: begin pairing (`PairRequest`).
pub const MSG_PAIR_REQUEST: u64 = 0x10;
/// `host → client`: SPAKE2 answer and confirmation (`PairChallenge`).
pub const MSG_PAIR_CHALLENGE: u64 = 0x11;
/// `client → host`: the client's confirmation (`PairProof`).
pub const MSG_PAIR_PROOF: u64 = 0x12;
/// `host → client`: ceremony outcome (`PairResult`).
pub const MSG_PAIR_RESULT: u64 = 0x13;
/// `host → client`: prove the paired device key on a carrier without client certificates.
pub const MSG_AUTH_CHALLENGE: u64 = 0x14;
/// `client → host`: the device key and its signature over the challenge. Its bound fits an
/// ML-DSA-87 key and signature, about 7.3 KB.
pub const MSG_AUTH_RESPONSE: u64 = 0x15;

/// `client → host`: switch display mode without reconnecting.
pub const MSG_RECONFIGURE: u64 = 0x20;
/// `host → client`: the answer to a `Reconfigure`. Accepted means the epoch that delivers it follows.
pub const MSG_RECONFIGURED: u64 = 0x21;
/// `host → client`: the video stream's config from epoch `n` on, before its first packet.
pub const MSG_STREAM_CONFIG: u64 = 0x22;
/// `host → client`: one audio stream's config from epoch `n` on, before its first datagram.
pub const MSG_AUDIO_CONFIG: u64 = 0x23;
/// `client → host`: retarget the encoder rate.
pub const MSG_SET_BITRATE: u64 = 0x24;
/// `host → client`: the rate in force, and why it is short of the ask.
pub const MSG_BITRATE_CHANGED: u64 = 0x25;
/// `host → client`: the host rebuilt its pipeline and nothing flowed for a while.
pub const MSG_PIPELINE_GAP: u64 = 0x26;
/// `host → client`: the screens the host built and the stream each rides (`ScreenLayout`).
pub const MSG_SCREEN_LAYOUT: u64 = 0x28;
/// `client → host`: the screens the client shows now (`Screens`). Under [`FEATURE_SCREENS`].
pub const MSG_SCREENS: u64 = 0x29;
/// `host → client`: how busy the host's CPU and GPU are (`HostLoad`). Under
/// [`FEATURE_HOST_LOAD`].
pub const MSG_HOST_LOAD: u64 = 0x2A;
/// `client → host`: a bandwidth probe, smooth or shaped.
pub const MSG_PROBE_REQUEST: u64 = 0x2B;
/// `host → client`: the probe's counts.
pub const MSG_PROBE_RESULT: u64 = 0x2C;
/// `client → host`, retired: an older client's display-latch report. Hosts skip it.
pub const MSG_PHASE_REPORT: u64 = 0x2D;
/// `host → client`: the pointer bitmap changed.
pub const MSG_CURSOR_SHAPE: u64 = 0x30;
/// `client → host`: who draws the cursor.
pub const MSG_CURSOR_RENDER: u64 = 0x31;
/// `host → client`: grants or remaining lifetime changed.
pub const MSG_ACCESS_UPDATE: u64 = 0x32;
/// `host → client`: the operator muted or unmuted this session.
pub const MSG_AUDIO_STATE: u64 = 0x33;
/// `host → client`: how the session's library launch turned out.
pub const MSG_LAUNCH_OUTCOME: u64 = 0x34;
/// `host → client`: the OS pad slots this session holds.
pub const MSG_PAD_SLOTS: u64 = 0x35;
/// `host → client`: the sealed shard size changes (`ShardPayloadChanged`).
pub const MSG_SHARD_PAYLOAD_CHANGED: u64 = 0x38;
/// `client → host`: the answer to a shard size change (`ShardPayloadAck`).
pub const MSG_SHARD_PAYLOAD_ACK: u64 = 0x39;
/// `client → host`: one clock skew round (`ClockProbe`).
pub const MSG_CLOCK_PROBE: u64 = 0x3A;
/// `host → client`: the answer to a clock round (`ClockEcho`).
pub const MSG_CLOCK_ECHO: u64 = 0x3B;
/// `host → client`: what the host waits on before the first picture (`StartStatus`).
pub const MSG_START_STATUS: u64 = 0x3C;
/// `host → client`: what the session may do on the compositor its stream runs on now
/// (`SessionCaps`). Under [`FEATURE_LIVE_CAPS`].
pub const MSG_SESSION_CAPS: u64 = 0x3D;
/// `host → client`: the video rate in force and what sets it (`RateLine`). Under
/// [`FEATURE_HOST_DECIDES`].
pub const MSG_RATE_LINE: u64 = 0x3E;
/// `client → host`: send the host's sound, or stop it (`AudioWanted`). Under
/// [`FEATURE_PAD_SESSION_AUDIO`].
pub const MSG_AUDIO_WANTED: u64 = 0x3F;

/// `client → host`, control stream: turn the shared clipboard on or off.
pub const MSG_CLIP_CONTROL: u64 = 0x40;
/// `host → client`, control stream: clipboard state and policy.
pub const MSG_CLIP_STATE: u64 = 0x41;
/// Both ways, control stream: the formats on offer, no bytes.
pub const MSG_CLIP_OFFER: u64 = 0x42;
/// Transfer stream, first frame: which format of which offer to pull.
pub const MSG_CLIP_FETCH: u64 = 0x43;
/// Transfer stream, answer: status and size, then the bytes until FIN.
pub const MSG_CLIP_FETCH_HDR: u64 = 0x44;
/// `client → host`, transfer stream, first frame: one file of a send (`FilePut`). Under
/// [`FEATURE_FILES`].
pub const MSG_FILE_PUT: u64 = 0x45;
/// `host → client`, transfer stream, twice: whether the file may come, then where it landed
/// (`FileAnswer`).
pub const MSG_FILE_ANSWER: u64 = 0x46;

/// Transfer stream, first frame: a question about copied files (`FileAsk`).
pub const MSG_FILE_ASK: u64 = 0x47;
/// Transfer stream: the answer to it (`FileTell`), then the list or the bytes until FIN.
pub const MSG_FILE_TELL: u64 = 0x48;
/// Transfer stream, after a `FileTell`: one entry of a list (`FileEntry`).
pub const MSG_FILE_ENTRY: u64 = 0x49;
/// `client → host`, control stream: the pointer left the stream with a button held, so what
/// is being dragged there (`DragAsk`). Under [`FEATURE_FILE_DRAG`].
pub const MSG_DRAG_ASK: u64 = 0x4A;
/// `host → client`, control stream: the files in that drag, or none (`DragFiles`).
pub const MSG_DRAG_FILES: u64 = 0x4B;
/// `client → host`, control stream: what the client did with the drag (`DragEnd`).
pub const MSG_DRAG_END: u64 = 0x4C;

/// Control stream: one input edge ([`crate::quic::InputEdge`]) — a key or mouse-button press or
/// release, or a character of text — that must not be lost, in order with the others. The body
/// is the event's own encoding.
pub const MSG_INPUT_EVENT: u64 = 0x50;
/// `client → host`, control stream: a captured pad's USB serial and feature replies, before its
/// arrival (`PadIdentity`).
pub const MSG_PAD_IDENTITY: u64 = 0x51;
/// `host → client`, control stream: a feature report the host's stack set on a pad's virtual
/// device, for the physical pad (`PadFeature`). Under [`FEATURE_PAD_WRITES`].
pub const MSG_PAD_FEATURE: u64 = 0x52;

/// `client → host`: send no video for now, or send it again (`VideoPause`). Under
/// [`FEATURE_VIDEO_PAUSE`].
pub const MSG_VIDEO_PAUSE: u64 = 0x60;

/// The end of a connection that reads a frame type. A browser is a client: it alone reads
/// [`MSG_AUTH_CHALLENGE`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reader {
    Host,
    Client,
    Both,
    /// A type this version does not read: a peer that gets one skips it.
    Nobody,
}

/// Every frame type: its name, its number, the bound on its body and the end that reads it. A
/// test beside each end's control stream holds its readers' source to the last column.
pub const FRAMES: &[(&str, u64, usize, Reader)] = {
    use Reader::*;
    &[
        ("MSG_CLIENT_HELLO", MSG_CLIENT_HELLO, 16 * 1024, Host),
        ("MSG_SERVER_HELLO", MSG_SERVER_HELLO, 16 * 1024, Client),
        ("MSG_READY", MSG_READY, 256, Host),
        ("MSG_PENDING", MSG_PENDING, 1024, Client),
        ("MSG_REDIRECT", MSG_REDIRECT, 1024, Client),
        ("MSG_REFUSED", MSG_REFUSED, 1024, Client),
        ("MSG_PROFILE_UNLOCK", MSG_PROFILE_UNLOCK, 2048, Host),
        ("MSG_ROLLOVER", MSG_ROLLOVER, 256, Nobody),
        ("MSG_PAD_HELLO", MSG_PAD_HELLO, 16 * 1024, Host),
        ("MSG_PAIR_REQUEST", MSG_PAIR_REQUEST, 8 * 1024, Host),
        ("MSG_PAIR_CHALLENGE", MSG_PAIR_CHALLENGE, 1024, Client),
        ("MSG_PAIR_PROOF", MSG_PAIR_PROOF, 256, Host),
        ("MSG_PAIR_RESULT", MSG_PAIR_RESULT, 256, Client),
        ("MSG_AUTH_CHALLENGE", MSG_AUTH_CHALLENGE, 256, Client),
        ("MSG_AUTH_RESPONSE", MSG_AUTH_RESPONSE, 8 * 1024, Host),
        ("MSG_RECONFIGURE", MSG_RECONFIGURE, 1024, Host),
        ("MSG_RECONFIGURED", MSG_RECONFIGURED, 1024, Client),
        ("MSG_STREAM_CONFIG", MSG_STREAM_CONFIG, 4096, Client),
        ("MSG_AUDIO_CONFIG", MSG_AUDIO_CONFIG, 1024, Client),
        ("MSG_SET_BITRATE", MSG_SET_BITRATE, 256, Host),
        ("MSG_BITRATE_CHANGED", MSG_BITRATE_CHANGED, 256, Client),
        ("MSG_PIPELINE_GAP", MSG_PIPELINE_GAP, 256, Client),
        ("MSG_SCREEN_LAYOUT", MSG_SCREEN_LAYOUT, 1024, Client),
        ("MSG_SCREENS", MSG_SCREENS, 1024, Host),
        ("MSG_HOST_LOAD", MSG_HOST_LOAD, 256, Client),
        ("MSG_PROBE_REQUEST", MSG_PROBE_REQUEST, 256, Host),
        ("MSG_PROBE_RESULT", MSG_PROBE_RESULT, 256, Client),
        ("MSG_PHASE_REPORT", MSG_PHASE_REPORT, 256, Nobody),
        ("MSG_CURSOR_SHAPE", MSG_CURSOR_SHAPE, 128 * 1024, Client),
        ("MSG_CURSOR_RENDER", MSG_CURSOR_RENDER, 256, Host),
        ("MSG_ACCESS_UPDATE", MSG_ACCESS_UPDATE, 256, Client),
        ("MSG_AUDIO_STATE", MSG_AUDIO_STATE, 256, Client),
        ("MSG_LAUNCH_OUTCOME", MSG_LAUNCH_OUTCOME, 1024, Client),
        ("MSG_PAD_SLOTS", MSG_PAD_SLOTS, 256, Client),
        (
            "MSG_SHARD_PAYLOAD_CHANGED",
            MSG_SHARD_PAYLOAD_CHANGED,
            256,
            Client,
        ),
        ("MSG_SHARD_PAYLOAD_ACK", MSG_SHARD_PAYLOAD_ACK, 256, Host),
        ("MSG_CLOCK_PROBE", MSG_CLOCK_PROBE, 256, Host),
        ("MSG_CLOCK_ECHO", MSG_CLOCK_ECHO, 256, Client),
        ("MSG_START_STATUS", MSG_START_STATUS, 256, Client),
        ("MSG_SESSION_CAPS", MSG_SESSION_CAPS, 256, Client),
        ("MSG_RATE_LINE", MSG_RATE_LINE, 256, Client),
        ("MSG_AUDIO_WANTED", MSG_AUDIO_WANTED, 256, Host),
        ("MSG_CLIP_CONTROL", MSG_CLIP_CONTROL, 256, Host),
        ("MSG_CLIP_STATE", MSG_CLIP_STATE, 256, Client),
        ("MSG_CLIP_OFFER", MSG_CLIP_OFFER, 8 * 1024, Both),
        ("MSG_CLIP_FETCH", MSG_CLIP_FETCH, 1024, Both),
        ("MSG_CLIP_FETCH_HDR", MSG_CLIP_FETCH_HDR, 256, Both),
        ("MSG_FILE_PUT", MSG_FILE_PUT, 2048, Host),
        ("MSG_FILE_ANSWER", MSG_FILE_ANSWER, 4096, Client),
        ("MSG_FILE_ASK", MSG_FILE_ASK, 2048, Both),
        ("MSG_FILE_TELL", MSG_FILE_TELL, 256, Both),
        ("MSG_FILE_ENTRY", MSG_FILE_ENTRY, 2048, Both),
        ("MSG_DRAG_ASK", MSG_DRAG_ASK, 256, Host),
        ("MSG_DRAG_FILES", MSG_DRAG_FILES, 256, Client),
        ("MSG_DRAG_END", MSG_DRAG_END, 256, Host),
        ("MSG_INPUT_EVENT", MSG_INPUT_EVENT, 256, Host),
        ("MSG_PAD_IDENTITY", MSG_PAD_IDENTITY, 8 * 1024, Host),
        ("MSG_PAD_FEATURE", MSG_PAD_FEATURE, 256, Client),
        ("MSG_VIDEO_PAUSE", MSG_VIDEO_PAUSE, 256, Host),
    ]
};

/// The bound on a body of type `ty`; [`UNKNOWN_MAX_BODY`] for a type this build does not know.
pub fn max_body(ty: u64) -> usize {
    FRAMES
        .iter()
        .find(|(_, t, ..)| *t == ty)
        .map_or(UNKNOWN_MAX_BODY, |&(_, _, bound, _)| bound)
}

/// The frame types a reader's source file reads, in [`FRAMES`] order. A read is a
/// `decode::<T>`, a `T::from_body`, a match arm on `T::TYPE` or on a frame's constant, or
/// `decode_input_event`. The file's test module and `//` comments do not count. Each end's
/// tests hold its readers to the table with it.
#[doc(hidden)]
pub fn frames_read_in(src: &str) -> Vec<u64> {
    macro_rules! names {
        ($($t:ty),* $(,)?) => {
            const NAMES: &[(fn() -> &'static str, u64)] =
                &[$((std::any::type_name::<$t>, <$t as super::msg::V2Message>::TYPE)),*];
        };
    }
    crate::typed_v2_messages!(names);
    let lines: Vec<&str> = src.lines().collect();
    let tests = lines
        .windows(2)
        .position(|w| w[0].starts_with("#[cfg(") && w[0].contains("test") && w[1].contains("mod "));
    let code = lines[..tests.unwrap_or(lines.len())]
        .iter()
        .map(|l| l.split("//").next().unwrap_or_default())
        .collect::<Vec<_>>()
        .join("\n");
    let decoded: Vec<&str> = code
        .split("decode::<")
        .skip(1)
        .filter_map(|s| s.split('>').next())
        .map(|t| t.rsplit("::").next().unwrap_or_default().trim())
        .collect();
    // `pat` at the start of a word.
    let has = |pat: String| {
        code.match_indices(&pat)
            .any(|(i, _)| !code[..i].ends_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    let arm = |name: &str| has(format!("{name} =>")) || has(format!("{name} if "));
    FRAMES
        .iter()
        .filter(|&&(name, ty, ..)| {
            let typed = NAMES.iter().find(|n| n.1 == ty).is_some_and(|n| {
                let t = (n.0)().rsplit("::").next().unwrap_or_default();
                decoded.contains(&t)
                    || has(format!("{t}::from_body("))
                    || arm(&format!("{t}::TYPE"))
            });
            typed || arm(name) || (ty == MSG_INPUT_EVENT && has("decode_input_event(".into()))
        })
        .map(|r| r.1)
        .collect()
}

// Stream types: the first varint on every QUIC stream. A stream of a type this build does not
// know is stopped with [`STOP_UNKNOWN_STREAM`], never read as the session ending.

/// Bidirectional, opened by the client first: handshake, config, state.
pub const STREAM_CONTROL: u64 = 0x00;
/// Client → host, unidirectional: reserved for input edges. This release sends them on the
/// control stream as [`MSG_INPUT_EVENT`].
pub const STREAM_INPUT: u64 = 0x01;
/// Bidirectional, one per transfer: clipboard formats and files. A connection whose first
/// stream is a transfer carries the files a device sends, beside the device's session.
pub const STREAM_TRANSFER: u64 = 0x02;
/// Bidirectional, one per request: the management API.
pub const STREAM_MANAGEMENT: u64 = 0x03;
/// Host → client, unidirectional, one per refusal: the [`MSG_REFUSED`] frame that words the
/// close that follows. A client that never accepts it still reads the close.
pub const STREAM_REFUSAL: u64 = 0x04;

// Datagram kinds: the first varint of every QUIC (and WebTransport) datagram. A reader skips a
// datagram of a kind it does not know, with no log and no count.

/// A media packet, on a carrier that has no raw UDP path (WebTransport).
pub const DGRAM_MEDIA: u64 = 0x00;
/// Audio of any stream: desktop, mic, a pad's haptics or speaker.
pub const DGRAM_AUDIO: u64 = 0x01;
/// Client → host input state: motion, sticks, scroll, pen, touch moves. Newest wins by `seq`.
pub const DGRAM_INPUT_STATE: u64 = 0x02;
/// Client → host receive state: each report window, and an open ask repeated a few times.
pub const DGRAM_FEEDBACK: u64 = 0x03;
/// Reserved for clock probe and echo; nothing sends or reads it. Clock rounds ride the control
/// stream ([`MSG_CLOCK_PROBE`], [`MSG_CLOCK_ECHO`]).
pub const DGRAM_CLOCK: u64 = 0x04;
/// Host → client rumble.
pub const DGRAM_RUMBLE: u64 = 0x05;
/// Host → client HID output (lights, triggers, raw reports).
pub const DGRAM_HID_OUTPUT: u64 = 0x06;
/// Host → client cursor position and visibility.
pub const DGRAM_CURSOR_STATE: u64 = 0x07;
/// Host → client per-frame host timing.
pub const DGRAM_HOST_TIMING: u64 = 0x08;
/// Host → client HDR mastering metadata.
pub const DGRAM_HDR_META: u64 = 0x09;
/// Client → host VR state ([`super::vr::State`]): head, hands, gaze and controllers. The host
/// hands it to its VR driver, never to an injector. [`super::vr::NewestState`] orders it.
pub const DGRAM_POSE: u64 = 0x0A;
/// Client → host facts about each video frame ([`super::report`]). Under
/// [`FEATURE_FRAME_REPORT`].
pub const DGRAM_FRAME_REPORT: u64 = 0x0B;

/// The clock a datagram's host stamp is mapped onto as it leaves ([`super::clock::SessionClock`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StampClock {
    /// A host instant, which keeps its age on the wire.
    Audio,
    /// A video frame's pts: every packet of the frame carries the same value.
    Video,
}

/// The byte a payload's 8-byte host stamp starts at, and the clock it is mapped onto.
pub type Stamp = (usize, StampClock);

/// Every payload tag of an audio, input-state or host-event datagram: its name, its first byte,
/// the kind that carries it, and its host stamp (`None`: none). A payload whose tag is not its
/// kind's is dropped.
#[rustfmt::skip]
pub const TAGS: &[(&str, u8, u64, Option<Stamp>)] = {
    use crate::quic::*;
    use StampClock::{Audio, Video};
    &[
        ("INPUT_MAGIC", crate::input::INPUT_MAGIC, DGRAM_INPUT_STATE, None),
        ("AUDIO_MAGIC", AUDIO_MAGIC, DGRAM_AUDIO, Some((5, Audio))),
        ("RUMBLE_MAGIC", RUMBLE_MAGIC, DGRAM_RUMBLE, None),
        ("MIC_MAGIC", MIC_MAGIC, DGRAM_AUDIO, None),
        ("RICH_INPUT_MAGIC", RICH_INPUT_MAGIC, DGRAM_INPUT_STATE, None),
        ("HIDOUT_MAGIC", HIDOUT_MAGIC, DGRAM_HID_OUTPUT, None),
        ("HDR_META_MAGIC", HDR_META_MAGIC, DGRAM_HDR_META, None),
        ("HOST_TIMING_MAGIC", HOST_TIMING_MAGIC, DGRAM_HOST_TIMING, Some((1, Video))),
        ("CURSOR_STATE_MAGIC", CURSOR_STATE_MAGIC, DGRAM_CURSOR_STATE, None),
        ("PAD_AUDIO_MAGIC", PAD_AUDIO_MAGIC, DGRAM_AUDIO, Some((7, Audio))),
        ("AUDIO_RED_MAGIC", AUDIO_RED_MAGIC, DGRAM_AUDIO, Some((5, Audio))),
        ("AUDIO_PCM_MAGIC", AUDIO_PCM_MAGIC, DGRAM_AUDIO, Some((5, Audio))),
        ("AUDIO_BITSTREAM_MAGIC", AUDIO_BITSTREAM_MAGIC, DGRAM_AUDIO, Some((5, Audio))),
        ("AUDIO_PCM_PARTS_MAGIC", AUDIO_PCM_PARTS_MAGIC, DGRAM_AUDIO, Some((5, Audio))),
        ("STATE_MAGIC", super::vr::STATE_MAGIC, DGRAM_POSE, None),
        ("OUTPUT_MAGIC", super::vr::OUTPUT_MAGIC, DGRAM_RUMBLE, None),
    ]
};

/// Payload tags no build sends and no other message may take: retired, or kept for a message
/// whose layout is not set. No kind carries one, so a datagram with it is dropped.
pub const UNUSED_TAGS: &[(&str, u8)] = &[
    ("VR pose, retired", 0xD6),
    ("VR haptic pulse, retired", 0xD7),
    ("VR waveform, kept", 0xDA),
];

/// [`Controller::model`](super::vr::Controller::model): some controller. A reader takes a number
/// it does not know as this one.
pub const VR_MODEL_OTHER: u16 = 0;
/// [`Controller::model`](super::vr::Controller::model): a PlayStation VR2 Sense controller.
pub const VR_MODEL_PSVR2_SENSE: u16 = 1;

/// The kind that carries payload tag `tag`; `None` for a tag no kind carries.
pub fn tag_kind(tag: u8) -> Option<u64> {
    TAGS.iter().find(|r| r.1 == tag).map(|r| r.2)
}

/// The host stamp payload tag `tag` carries; `None` when it carries none.
pub fn tag_stamp(tag: u8) -> Option<Stamp> {
    TAGS.iter().find(|r| r.1 == tag).and_then(|r| r.3)
}

/// Stream stop code for a stream type this build does not know.
pub const STOP_UNKNOWN_STREAM: u32 = 0x71;

/// Close code for a management connection refused before its first stream: the management API
/// is not up yet, or the address or device already holds every tunnel it may.
pub const MANAGEMENT_REFUSED_CLOSE_CODE: u32 = 0x4d;

// Feature bits 0–31 are the four `punktfunk/1` capability bytes in place, so core maps between
// the wires exactly: `video_caps` 0–7, `client_caps` 8–15, `host_caps` 16–23, `host_caps2`
// 24–31. A feature new to this wire takes the next free bit from 32 and a constant here.

/// First bit of `punktfunk/1`'s `video_caps`.
pub const FEATURE_V1_VIDEO_CAPS: u32 = 0;
/// First bit of `punktfunk/1`'s `client_caps`.
pub const FEATURE_V1_CLIENT_CAPS: u32 = 8;
/// First bit of `punktfunk/1`'s `host_caps`.
pub const FEATURE_V1_HOST_CAPS: u32 = 16;
/// First bit of `punktfunk/1`'s `host_caps2`.
pub const FEATURE_V1_HOST_CAPS2: u32 = 24;
/// Both ends: the host sends a `StreamConfig` for every epoch, and the client moves its mode
/// at that epoch's first frame. `Reconfigured` then only says a switch was accepted.
pub const FEATURE_STREAM_CONFIG: u32 = 32;
/// Both ends: a feature report for a client's pad rides the control stream
/// ([`MSG_PAD_FEATURE`]), where a lost one is resent; output reports stay datagrams.
pub const FEATURE_PAD_WRITES: u32 = 33;
/// Both ends: the client reads `ServerHello`'s profile echo and follows a `Redirect`, and the
/// host resolves `ClientHello`'s profile. A host redirects only a client that sets it.
pub const FEATURE_PROFILES: u32 = 34;
/// Both ends: a sealed media packet leaves its whole header
/// ([`V2_HEADER_LEN`](crate::packet::V2_HEADER_LEN) bytes) in the clear, bound as associated
/// data, so the receiver opens each shard straight into its frame. Without it only the tag and
/// packet number are clear.
pub const FEATURE_CLEAR_PLACEMENT: u32 = 35;
/// Both ends, beside [`FEATURE_STREAM_CONFIG`]: an epoch's `StreamConfig` may change codec, bit
/// depth, colour or chroma, and the client rebuilds its decoder at that epoch's first frame. The
/// client sets it only when its embedder said it rebuilds; a `Reconfigure` may then ask for
/// another codec.
pub const FEATURE_FORMAT_EPOCH: u32 = 36;
/// Both ends: an `AudioConfig` may change codec, rate or channels from its `first_seq` on, and
/// the client reopens its player there. Set only when the embedder said it reopens.
pub const FEATURE_AUDIO_EPOCH: u32 = 37;
/// Both ends: the client shows more than one screen. Its `ClientHello` lists them, the host
/// streams each past the first on a stream id of its own and says so in a `ScreenLayout`.
pub const FEATURE_SCREENS: u32 = 38;
/// Both ends: a finger or continuous scroll may carry
/// [`SCROLL_FLAG_AXIS_UNITS`](crate::input::scroll::SCROLL_FLAG_AXIS_UNITS), and a host that
/// injects wheel clicks counts it at
/// [`SCROLL_AXIS_UNITS_PER_DETENT`](crate::input::scroll::SCROLL_AXIS_UNITS_PER_DETENT) a click
/// instead of [`SCROLL_DIP_PER_DETENT`](crate::input::scroll::SCROLL_DIP_PER_DETENT).
pub const FEATURE_SCROLL_AXIS_UNITS: u32 = 39;
/// Both ends: the client's display shows full-range SDR as studio range (Qualcomm's display
/// HAL), so the host encodes SDR at studio range. HDR follows [`FEATURE_STUDIO_RANGE_HDR`]. The
/// Welcome's colour says which range the session got; PyroWave stays full.
pub const FEATURE_STUDIO_RANGE: u32 = 40;
/// Both ends: the client's display shows full-range HDR10 as studio range, so the host encodes
/// HDR at studio range. The Welcome's colour says which range the session got; PyroWave stays
/// full.
pub const FEATURE_STUDIO_RANGE_HDR: u32 = 41;
/// Client: it can send `ProfileUnlock`, because its embedder asks the player for a profile's
/// password. A host refuses a locked profile to a client without it with a sentence to update.
pub const FEATURE_PROFILE_UNLOCK: u32 = 42;
/// Client, on one dial: a `ProfileUnlock` follows this `ClientHello` on the control stream
/// ([`super::hello::ClientHello::unlock_follows`]). A host never sets it.
pub const FEATURE_UNLOCK_FOLLOWS: u32 = 43;
/// Both ends: a lossless PCM frame too big for one datagram travels as `0xD5` parts
/// ([`AUDIO_PCM_PARTS_MAGIC`](crate::quic::AUDIO_PCM_PARTS_MAGIC)), which the client joins
/// before its decoder. A host sends parts only to a client that sets it.
pub const FEATURE_PCM_PARTS: u32 = 44;
/// Both ends: the host presents `TouchpadFrame`s (rich kind `0x06`) on a virtual touchpad of its
/// own, so the host OS owns pointer speed, scrolling and gestures. A client sends frames only
/// under it.
pub const FEATURE_TOUCHPAD: u32 = 45;
/// Host, beside [`FEATURE_TOUCHPAD`]: the host OS turns a tap on that touchpad into a click.
/// Without it a source with no button of its own makes its own clicks and retracts its taps.
/// The client offers it to read it.
pub const FEATURE_TOUCHPAD_TAPS: u32 = 46;
/// Both ends, beside [`FEATURE_FORMAT_EPOCH`]: a `Reconfigure` may ask for SDR, or for the HDR
/// the connect asked for, on the running stream (`Reconfigure::hdr`). A host without it reads
/// the ask as a mode switch.
pub const FEATURE_HDR_ASK: u32 = 47;
/// Retired: a VR session whose poses and haptic pulses ride the retired [`UNUSED_TAGS`].
pub const FEATURE_VR_RETIRED: u32 = 48;
/// Retired: the host's offer of [`FEATURE_VR_RETIRED`].
pub const FEATURE_VR_OFFER_RETIRED: u32 = 49;
/// Both ends: a VR session. The client has a headset and describes it
/// ([`super::vr::VrHeadset`]); the host runs SteamVR for it and answers
/// ([`super::vr::VrAnswer`]). Every unit of the first video stream then ends in a frame
/// trailer, and no other stream's does; [`super::vr::State`] rides [`DGRAM_POSE`], and
/// [`super::vr::Output`] rides [`DGRAM_RUMBLE`].
pub const FEATURE_VR: u32 = 50;
/// Host: it serves VR, with the gate on and SteamVR installed. The client offers it to read it,
/// with or without a headset; an old host drops it.
pub const FEATURE_VR_OFFER: u32 = 51;
/// Both ends: the host tells the client what the session may do each time the compositor its
/// stream runs on changes (`SessionCaps`). A client sets it only when its embedder reads the
/// compositor and the capabilities again after a change; a host sends `SessionCaps` only to a
/// client that set it.
pub const FEATURE_LIVE_CAPS: u32 = 52;
/// Both ends: the client sends the frame report ([`super::report`], [`DGRAM_FRAME_REPORT`]) and
/// the host reads it. It goes beside `Feedback`, which stays as it is.
pub const FEATURE_FRAME_REPORT: u32 = 53;
/// Both ends, and only beside [`FEATURE_FRAME_REPORT`]
/// ([`FeatureSet::host_decides`](super::features::FeatureSet::host_decides)): the host decides
/// the video rate from the frame report. It sends an opening train and `RateLine`; the client
/// asks for no rate and measures no link. The user's own choice still goes out as `SetBitrate`.
pub const FEATURE_HOST_DECIDES: u32 = 54;
/// Both ends: the host sends how busy its CPU and GPU are (`HostLoad`), at most once a second. A
/// client whose overlay has the figures sets it, open or not: the host measures nothing until
/// one does.
pub const FEATURE_HOST_LOAD: u32 = 55;
/// Host only, in the `ServerHello` that answers a `PadHello`: the session is a pad session. It
/// carries the client's controllers and no picture, so the hello's video fields say nothing.
pub const FEATURE_PAD_SESSION: u32 = 56;
/// Both ends, in a pad session only: the host sends its sound when the client asks
/// (`AudioWanted`). It sends none before that, and captures nothing. The `Welcome`'s audio fields
/// state the format.
pub const FEATURE_PAD_SESSION_AUDIO: u32 = 57;
/// Both ends: the client may send files, one transfer stream each (`FilePut`, `FileAnswer`). A
/// host without it drops such a stream unanswered.
pub const FEATURE_FILES: u32 = 58;
/// Host, beside [`FEATURE_FILES`]: its setting takes files, so a send can land. The client
/// offers it to read it, and opens no transfer without it.
pub const FEATURE_FILES_OPEN: u32 = 59;
/// Both ends: the client may ask what is dragged where its pointer left the stream
/// (`DragAsk`) and take those files. A host sets it where it can look at a drag and its
/// setting takes files.
pub const FEATURE_FILE_DRAG: u32 = 60;
/// Both ends: the client may stop the session's video and start it again (`VideoPause`). Sound,
/// input and the session go on. Video starts again with a keyframe, after an opening train
/// where the host decides the rate.
pub const FEATURE_VIDEO_PAUSE: u32 = 61;
/// Client: this build names a `TakenOver` close. A host sends that close only to a client that
/// sets it, any other gets a plain end.
pub const FEATURE_TAKEN_OVER: u32 = 62;
/// Client: while it waits for the host's operator it shows the device code of the certificate
/// `Pending::device` names. A host parks an ML-DSA-87 certificate it holds no record of only for
/// such a client; an older one would show its P-256 code.
pub const FEATURE_DEVICE_CODE: u32 = 63;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::InputKind;
    use crate::quic::StartStage;

    const STREAMS: &[(&str, u64)] = &[
        ("STREAM_CONTROL", STREAM_CONTROL),
        ("STREAM_INPUT", STREAM_INPUT),
        ("STREAM_TRANSFER", STREAM_TRANSFER),
        ("STREAM_MANAGEMENT", STREAM_MANAGEMENT),
        ("STREAM_REFUSAL", STREAM_REFUSAL),
    ];

    const DGRAMS: &[(&str, u64)] = &[
        ("DGRAM_MEDIA", DGRAM_MEDIA),
        ("DGRAM_AUDIO", DGRAM_AUDIO),
        ("DGRAM_INPUT_STATE", DGRAM_INPUT_STATE),
        ("DGRAM_FEEDBACK", DGRAM_FEEDBACK),
        ("DGRAM_CLOCK", DGRAM_CLOCK),
        ("DGRAM_RUMBLE", DGRAM_RUMBLE),
        ("DGRAM_HID_OUTPUT", DGRAM_HID_OUTPUT),
        ("DGRAM_CURSOR_STATE", DGRAM_CURSOR_STATE),
        ("DGRAM_HOST_TIMING", DGRAM_HOST_TIMING),
        ("DGRAM_HDR_META", DGRAM_HDR_META),
        ("DGRAM_POSE", DGRAM_POSE),
        ("DGRAM_FRAME_REPORT", DGRAM_FRAME_REPORT),
    ];

    /// Bit positions; the four `punktfunk/1` bytes are 8 wide each.
    const FEATURES: &[(&str, u32)] = &[
        ("FEATURE_V1_VIDEO_CAPS", FEATURE_V1_VIDEO_CAPS),
        ("FEATURE_V1_CLIENT_CAPS", FEATURE_V1_CLIENT_CAPS),
        ("FEATURE_V1_HOST_CAPS", FEATURE_V1_HOST_CAPS),
        ("FEATURE_V1_HOST_CAPS2", FEATURE_V1_HOST_CAPS2),
        ("FEATURE_STREAM_CONFIG", FEATURE_STREAM_CONFIG),
        ("FEATURE_PAD_WRITES", FEATURE_PAD_WRITES),
        ("FEATURE_PROFILES", FEATURE_PROFILES),
        ("FEATURE_CLEAR_PLACEMENT", FEATURE_CLEAR_PLACEMENT),
        ("FEATURE_FORMAT_EPOCH", FEATURE_FORMAT_EPOCH),
        ("FEATURE_AUDIO_EPOCH", FEATURE_AUDIO_EPOCH),
        ("FEATURE_SCREENS", FEATURE_SCREENS),
        ("FEATURE_SCROLL_AXIS_UNITS", FEATURE_SCROLL_AXIS_UNITS),
        ("FEATURE_STUDIO_RANGE", FEATURE_STUDIO_RANGE),
        ("FEATURE_STUDIO_RANGE_HDR", FEATURE_STUDIO_RANGE_HDR),
        ("FEATURE_PROFILE_UNLOCK", FEATURE_PROFILE_UNLOCK),
        ("FEATURE_UNLOCK_FOLLOWS", FEATURE_UNLOCK_FOLLOWS),
        ("FEATURE_PCM_PARTS", FEATURE_PCM_PARTS),
        ("FEATURE_TOUCHPAD", FEATURE_TOUCHPAD),
        ("FEATURE_TOUCHPAD_TAPS", FEATURE_TOUCHPAD_TAPS),
        ("FEATURE_HDR_ASK", FEATURE_HDR_ASK),
        ("FEATURE_VR_RETIRED", FEATURE_VR_RETIRED),
        ("FEATURE_VR_OFFER_RETIRED", FEATURE_VR_OFFER_RETIRED),
        ("FEATURE_VR", FEATURE_VR),
        ("FEATURE_VR_OFFER", FEATURE_VR_OFFER),
        ("FEATURE_LIVE_CAPS", FEATURE_LIVE_CAPS),
        ("FEATURE_FRAME_REPORT", FEATURE_FRAME_REPORT),
        ("FEATURE_HOST_DECIDES", FEATURE_HOST_DECIDES),
        ("FEATURE_HOST_LOAD", FEATURE_HOST_LOAD),
        ("FEATURE_PAD_SESSION", FEATURE_PAD_SESSION),
        ("FEATURE_PAD_SESSION_AUDIO", FEATURE_PAD_SESSION_AUDIO),
        ("FEATURE_FILES", FEATURE_FILES),
        ("FEATURE_FILES_OPEN", FEATURE_FILES_OPEN),
        ("FEATURE_FILE_DRAG", FEATURE_FILE_DRAG),
        ("FEATURE_VIDEO_PAUSE", FEATURE_VIDEO_PAUSE),
        ("FEATURE_TAKEN_OVER", FEATURE_TAKEN_OVER),
        ("FEATURE_DEVICE_CODE", FEATURE_DEVICE_CODE),
    ];

    const VR_MODELS: &[(&str, u16)] = &[
        ("VR_MODEL_OTHER", VR_MODEL_OTHER),
        ("VR_MODEL_PSVR2_SENSE", VR_MODEL_PSVR2_SENSE),
    ];

    /// Every close and stop code either wire uses: each refusal by its token, then the codes
    /// that are not a refusal. The clipboard's code exists only with the transport feature.
    fn codes() -> Vec<(&'static str, u32)> {
        use crate::quic::{
            RejectReason, ACCESS_GRANTED_CLOSE_CODE, APP_EXITED_CLOSE_CODE, PATH_SHRANK_CLOSE_CODE,
            QUIT_CLOSE_CODE,
        };
        let reasons = RejectReason::ALL
            .iter()
            .map(|r| (r.as_str(), r.close_code()));
        reasons
            .chain([
                ("ACCESS_GRANTED_CLOSE_CODE", ACCESS_GRANTED_CLOSE_CODE),
                ("QUIT_CLOSE_CODE", QUIT_CLOSE_CODE),
                ("APP_EXITED_CLOSE_CODE", APP_EXITED_CLOSE_CODE),
                ("PATH_SHRANK_CLOSE_CODE", PATH_SHRANK_CLOSE_CODE),
                #[cfg(feature = "quic")]
                (
                    "CLIP_CANCELLED_CODE",
                    crate::quic::clipstream::CLIP_CANCELLED_CODE,
                ),
                ("STOP_UNKNOWN_STREAM", STOP_UNKNOWN_STREAM),
                (
                    "MANAGEMENT_REFUSED_CLOSE_CODE",
                    MANAGEMENT_REFUSED_CLOSE_CODE,
                ),
            ])
            .collect()
    }

    // Sub-kinds: a byte inside a payload that says what the rest of it is.

    const RICH_KINDS: &[(&str, u8)] = {
        use crate::quic::datagram::*;
        &[
            ("RICH_TOUCHPAD", RICH_TOUCHPAD),
            ("RICH_MOTION", RICH_MOTION),
            ("RICH_TOUCHPAD_EX", RICH_TOUCHPAD_EX),
            ("RICH_HID_REPORT", RICH_HID_REPORT),
            ("RICH_PEN", RICH_PEN),
            ("RICH_TOUCHPAD_FRAME", RICH_TOUCHPAD_FRAME),
            ("RICH_PAD_STATUS", RICH_PAD_STATUS),
        ]
    };

    const HIDOUT_KINDS: &[(&str, u8)] = {
        use crate::quic::datagram::*;
        &[
            ("HIDOUT_LED", HIDOUT_LED),
            ("HIDOUT_PLAYER_LEDS", HIDOUT_PLAYER_LEDS),
            ("HIDOUT_TRIGGER", HIDOUT_TRIGGER),
            ("HIDOUT_TRACKPAD_HAPTIC", HIDOUT_TRACKPAD_HAPTIC),
            ("HIDOUT_HID_RAW", HIDOUT_HID_RAW),
            ("HIDOUT_AUDIO_CTL", HIDOUT_AUDIO_CTL),
            ("HIDOUT_MIC_LED", HIDOUT_MIC_LED),
        ]
    };

    const HID_RAW_KINDS: &[(&str, u8)] = &[
        ("HID_RAW_OUTPUT", crate::quic::HID_RAW_OUTPUT),
        ("HID_RAW_FEATURE", crate::quic::HID_RAW_FEATURE),
    ];

    const PAD_AUDIO_KINDS: &[(&str, u8)] = &[
        (
            "PAD_AUDIO_KIND_HAPTICS",
            crate::quic::PAD_AUDIO_KIND_HAPTICS,
        ),
        (
            "PAD_AUDIO_KIND_SPEAKER",
            crate::quic::PAD_AUDIO_KIND_SPEAKER,
        ),
    ];

    /// `InputEvent::kind`, the byte after `INPUT_MAGIC`.
    const INPUT_KINDS: &[(&str, InputKind)] = {
        use InputKind::*;
        &[
            ("KeyDown", KeyDown),
            ("KeyUp", KeyUp),
            ("MouseMove", MouseMove),
            ("MouseMoveAbs", MouseMoveAbs),
            ("MouseButtonDown", MouseButtonDown),
            ("MouseButtonUp", MouseButtonUp),
            ("MouseScroll", MouseScroll),
            ("GamepadButton", GamepadButton),
            ("GamepadAxis", GamepadAxis),
            ("TouchDown", TouchDown),
            ("TouchMove", TouchMove),
            ("TouchUp", TouchUp),
            ("GamepadState", GamepadState),
            ("GamepadRemove", GamepadRemove),
            ("GamepadArrival", GamepadArrival),
            ("TextInput", TextInput),
            ("Scroll", Scroll),
        ]
    };

    /// `StartStatus::stage`, inside `MSG_START_STATUS`.
    const START_STAGES: &[(&str, StartStage)] = {
        use StartStage::*;
        &[
            ("Starting", Starting),
            ("ClosingSteam", ClosingSteam),
            ("StartingSteam", StartingSteam),
            ("UpdatingSteam", UpdatingSteam),
            ("InstallingSteamUpdate", InstallingSteamUpdate),
        ]
    };

    // Flags: each one bit of its word.

    const CURSOR_FLAGS: &[(&str, u32)] = &[
        ("CURSOR_VISIBLE", crate::quic::CURSOR_VISIBLE as u32),
        (
            "CURSOR_RELATIVE_HINT",
            crate::quic::CURSOR_RELATIVE_HINT as u32,
        ),
    ];

    /// The media header's `flags`, and the one bit core adds to a frame it hands out.
    const MEDIA_FLAGS: &[(&str, u32)] = {
        use crate::packet::*;
        &[
            ("FLAG_PIC", FLAG_PIC as u32),
            ("FLAG_SOF", FLAG_SOF as u32),
            ("FLAG_PROBE", FLAG_PROBE as u32),
            ("USER_FLAG_RECOVERY_POINT", USER_FLAG_RECOVERY_POINT),
            ("USER_FLAG_RECOVERY_ANCHOR", USER_FLAG_RECOVERY_ANCHOR),
            ("USER_FLAG_CHUNK_ALIGNED", USER_FLAG_CHUNK_ALIGNED),
            ("USER_FLAG_SLICE_STREAM", USER_FLAG_SLICE_STREAM),
            ("USER_FLAG_REPEAT", USER_FLAG_REPEAT),
            ("USER_FLAG_RECOVERY_CLOSE", USER_FLAG_RECOVERY_CLOSE),
            ("FLAG_TRAIN", FLAG_TRAIN),
            ("V2_LAST_BLOCK", V2_LAST_BLOCK as u32),
            ("FRAME_NEW_FORMAT", FRAME_NEW_FORMAT),
        ]
    };

    /// A VR controller's buttons: numbers, each a place in its eight edge counts.
    const VR_BUTTONS: &[(&str, usize)] = {
        use crate::quic::v2::vr::button::*;
        &[
            ("TRIGGER", TRIGGER),
            ("GRIP", GRIP),
            ("STICK", STICK),
            ("SYSTEM", SYSTEM),
            ("MENU", MENU),
            ("LOWER", LOWER),
            ("UPPER", UPPER),
        ]
    };

    /// What a VR controller can play.
    const VR_PLAYS: &[(&str, u32)] = {
        use crate::quic::v2::vr::plays::*;
        &[
            ("PULSES", PULSES as u32),
            ("WAVEFORMS", WAVEFORMS as u32),
            ("TRIGGER_EFFECTS", TRIGGER_EFFECTS as u32),
        ]
    };

    fn assert_unique<T: PartialEq + std::fmt::Debug + Copy>(
        what: &str,
        xs: impl Iterator<Item = (&'static str, T)>,
    ) {
        let xs: Vec<_> = xs.collect();
        for (i, (name, v)) in xs.iter().enumerate() {
            if let Some((other, _)) = xs[..i].iter().find(|(_, w)| w == v) {
                panic!("{what}: {name} and {other} share {v:?}");
            }
        }
    }

    #[test]
    fn numbers_are_unique() {
        assert_unique("frame type", FRAMES.iter().map(|&(n, t, ..)| (n, t)));
        assert_unique("stream type", STREAMS.iter().copied());
        assert_unique("datagram kind", DGRAMS.iter().copied());
        let tags = TAGS.iter().map(|&(n, t, _, _)| (n, t));
        assert_unique("payload tag", tags.chain(UNUSED_TAGS.iter().copied()));
        assert_unique("close code", codes().into_iter());
        assert_unique("feature bit", FEATURES.iter().copied());
        assert_unique("rich-input kind", RICH_KINDS.iter().copied());
        assert_unique("HID-output kind", HIDOUT_KINDS.iter().copied());
        assert_unique("HID raw kind", HID_RAW_KINDS.iter().copied());
        assert_unique("pad-audio kind", PAD_AUDIO_KINDS.iter().copied());
        assert_unique(
            "input event kind",
            INPUT_KINDS.iter().map(|&(n, k)| (n, k as u8)),
        );
        assert_unique(
            "start stage",
            START_STAGES.iter().map(|&(n, s)| (n, s as u8)),
        );
        assert_unique("cursor flag", CURSOR_FLAGS.iter().copied());
        assert_unique("media flag", MEDIA_FLAGS.iter().copied());
        assert_unique("VR controller model", VR_MODELS.iter().copied());
        assert_unique("VR button", VR_BUTTONS.iter().copied());
        assert!(VR_BUTTONS.iter().all(|&(_, n)| n < 8));
        assert_unique("VR controller output", VR_PLAYS.iter().copied());
        for &(name, bit) in CURSOR_FLAGS.iter().chain(MEDIA_FLAGS).chain(VR_PLAYS) {
            assert!(bit.is_power_of_two(), "{name} is not one bit");
        }
        // A bit of its own never lands inside one of the four capability bytes.
        assert!(FEATURES
            .iter()
            .filter(|(n, _)| !n.starts_with("FEATURE_V1_"))
            .all(|&(_, bit)| (32..128).contains(&bit)));
    }

    /// A number on the wire is never given a second meaning: these stay what they are.
    #[test]
    fn the_vr_numbers_are_pinned() {
        let unused: Vec<u8> = UNUSED_TAGS.iter().map(|&(_, t)| t).collect();
        assert_eq!(unused, [0xD6, 0xD7, 0xDA]);
        assert!(unused.iter().all(|&t| tag_kind(t).is_none()));
        assert_eq!((tag_kind(0xD8), tag_kind(0xD9)), (Some(0x0A), Some(0x05)));
        assert_eq!((FEATURE_VR_RETIRED, FEATURE_VR_OFFER_RETIRED), (48, 49));
        assert_eq!((FEATURE_VR, FEATURE_VR_OFFER), (50, 51));
        assert_eq!((VR_MODEL_OTHER, VR_MODEL_PSVR2_SENSE), (0, 1));
        let buttons: Vec<usize> = VR_BUTTONS.iter().map(|&(_, n)| n).collect();
        assert_eq!(buttons, [0, 1, 2, 3, 4, 5, 6]);
        let plays: Vec<u32> = VR_PLAYS.iter().map(|&(_, b)| b).collect();
        assert_eq!(plays, [1, 2, 4]);
    }

    /// `from_u8` is a second list of each enum's bytes: every byte it takes is a tabled kind,
    /// read back as itself.
    #[test]
    fn every_kind_reads_back_from_its_byte() {
        for &(name, k) in INPUT_KINDS {
            assert_eq!(InputKind::from_u8(k as u8), Some(k), "{name}");
        }
        let read = (0..=u8::MAX).filter_map(InputKind::from_u8).count();
        assert_eq!(read, INPUT_KINDS.len(), "input event kinds");
        for &(name, s) in START_STAGES {
            assert_eq!(StartStage::from_u8(s as u8), s, "{name}");
        }
        for b in 0..=u8::MAX {
            let s = StartStage::from_u8(b);
            assert!(START_STAGES.iter().any(|&(_, t)| t == s), "{s:?}");
        }
    }

    /// The name a line declares as a `const`, `pub(super) const` or `pub const` at the top of
    /// its file.
    fn const_name(line: &str) -> Option<&str> {
        ["pub const ", "pub(super) const ", "const "]
            .iter()
            .find_map(|p| line.strip_prefix(p))?
            .split(':')
            .next()
    }

    #[test]
    fn every_number_is_tabled() {
        let codes = codes();
        for line in include_str!("registry.rs").lines() {
            let Some(name) = const_name(line) else {
                continue;
            };
            let tabled = if name.starts_with("MSG_") {
                FRAMES.iter().any(|(n, ..)| *n == name)
            } else if name.starts_with("STREAM_") {
                STREAMS.iter().any(|(n, _)| *n == name)
            } else if name.starts_with("DGRAM_") {
                DGRAMS.iter().any(|(n, _)| *n == name)
            } else if name.starts_with("STOP_") || name.ends_with("_CLOSE_CODE") {
                codes.iter().any(|(n, _)| *n == name)
            } else if name.starts_with("FEATURE_") {
                FEATURES.iter().any(|(n, _)| *n == name)
            } else if name.starts_with("VR_MODEL_") {
                VR_MODELS.iter().any(|(n, _)| *n == name)
            } else {
                true
            };
            assert!(tabled, "{name} is missing from its registry table");
        }
        let tag_files = [
            include_str!("../datagram.rs"),
            include_str!("../../input.rs"),
            include_str!("vr.rs"),
        ];
        for line in tag_files.iter().flat_map(|f| f.lines()) {
            let Some(name) = const_name(line).filter(|n| n.ends_with("_MAGIC")) else {
                continue;
            };
            assert!(
                TAGS.iter().any(|&(n, ..)| n == name),
                "{name} is missing from TAGS"
            );
        }
        let sub_kinds: [(&str, &[(&str, u8)]); 4] = [
            ("RICH_", RICH_KINDS),
            ("HIDOUT_", HIDOUT_KINDS),
            ("HID_RAW_", HID_RAW_KINDS),
            ("PAD_AUDIO_KIND_", PAD_AUDIO_KINDS),
        ];
        // The only indented constants in `vr.rs` are those of `vr::button` and `vr::plays`.
        let indented = include_str!("vr.rs")
            .lines()
            .filter(|l| l.starts_with("    pub const "));
        for name in indented.filter_map(|l| const_name(l.trim_start())) {
            let tabled = VR_BUTTONS.iter().any(|&(n, _)| n == name)
                || VR_PLAYS.iter().any(|&(n, _)| n == name);
            assert!(tabled, "{name} is missing from VR_BUTTONS and VR_PLAYS");
        }
        for line in include_str!("../datagram.rs").lines() {
            let Some(name) = const_name(line).filter(|n| !n.ends_with("_MAGIC")) else {
                continue;
            };
            let Some(&(_, table)) = sub_kinds.iter().find(|(p, _)| name.starts_with(p)) else {
                continue;
            };
            let tabled = table.iter().any(|&(n, _)| n == name);
            assert!(tabled, "{name} is missing from its sub-kind table");
        }
    }

    #[test]
    fn bounds_are_set_and_unknown_types_get_the_default() {
        assert_eq!(max_body(MSG_CURSOR_SHAPE), 128 * 1024);
        assert_eq!(max_body(0x3FFF), UNKNOWN_MAX_BODY);
        assert!(FRAMES.iter().all(|&(_, _, b, _)| b >= 256));
    }
}
