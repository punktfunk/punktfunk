//! Native audio plane: desktop capture → Opus (`AUDIO_MAGIC` / `AUDIO_RED_MAGIC`) or lossless
//! PCM (`AUDIO_PCM_MAGIC`) at the negotiated channel count. Opus is 48 kHz, 5 ms, constrained
//! VBR at [`AudioTier`](punktfunk_core::audio::AudioTier). PCM covers both rate families
//! (44.1/48/88.2/96/176.4 kHz), 16/24-bit, and a negotiated frame duration — see
//! `design/hi-res-audio.md`. The third plane is AC-3 / E-AC-3 (`AUDIO_BITSTREAM_MAGIC`) for a
//! client that passes it through to a receiver.
//!
//! The plane is chosen once at handshake and never switches: the client's output device is
//! open at a fixed rate. [`native_encoder`] and [`audio_thread`] build on every target (libopus
//! is vendored); off Linux and Windows `pf_audio` has no capturer, so a dev build streams
//! video only.
//! Unlike GameStream this path has no FEC, so it uses constrained VBR rather than hard CBR —
//! see [`native_encoder`].

use super::*;

use crate::audio::{CaptureLease, CaptureRoute, Ready};
use punktfunk_core::audio::{bitstream, pcm};

use crate::audio::frame::FrameAssembler;
use crate::audio::pacer::{Pacer, Release};

/// Wire clock: `pts_ns` is an anchor plus a running total of interleaved samples.
///
/// `frame_us` is a label. `pcm::samples_per_frame` floors, so a rung is a real duration only
/// when the rate divides it — every rung divides the 48 kHz family; none of the seven divides
/// 44 100 Hz. A "5 ms" frame at 44 100 Hz is 220 samples/ch = 4 988 662 ns. Stamping
/// `pts += frame_us * 1000` runs **2 268 ppm fast** (2.3 ms/s invented) for the session.
///
/// [`reanchor`](Self::reanchor) only moves FORWARD (must not un-send frames already on the
/// wire), so a fast clock is never pulled back. Counting samples cannot drift. A running
/// total also beats summing per-frame `frame_duration_ns` (~1 ns/frame remainder); this
/// accumulates zero.
struct PtsClock {
    base_ns: u64,
    samples: usize,
    rate_hz: u32,
    channels: u8,
    /// Fold factor for [`advance`](Self::advance): interleaved samples in one second.
    samples_per_sec: usize,
}

impl PtsClock {
    fn new(rate_hz: u32, channels: u8) -> PtsClock {
        PtsClock {
            base_ns: 0,
            samples: 0,
            rate_hz,
            channels,
            samples_per_sec: rate_hz as usize * channels as usize,
        }
    }

    /// Pts of the NEXT frame to leave, real or synthesized.
    fn pts_ns(&self) -> u64 {
        self.base_ns + pcm::frame_duration_ns(self.samples, self.rate_hz, self.channels)
    }

    fn advance(&mut self, samples: usize) {
        self.samples += samples;
        // Fold whole seconds into the base: `frame_duration_ns` takes a `usize` (32-bit on
        // some targets; 176 400 Hz 7.1 is 1.4 M samples/s). Exact — `rate_hz × channels`
        // interleaved samples are 1 000 000 000 ns at every rate this plane carries, so the
        // fold is invisible to `pts_ns`.
        if self.samples_per_sec > 0 && self.samples >= self.samples_per_sec {
            let secs = self.samples / self.samples_per_sec;
            self.base_ns += secs as u64 * 1_000_000_000;
            self.samples -= secs * self.samples_per_sec;
        }
    }

    /// Re-anchor on a capture arrival — **forward only**.
    ///
    /// Infill may have already advanced the wire clock; an arrival-derived anchor can land at
    /// or before the last sent pts. Moving back would re-issue a pts the client has played.
    /// Restarts the running total: the new base already covers the old base plus its samples.
    fn reanchor(&mut self, anchor_ns: u64) {
        if anchor_ns > self.pts_ns() {
            self.base_ns = anchor_ns;
            self.samples = 0;
        }
    }
}

/// Opus encoder for `channels` (2/6/8) at `tier`, constrained VBR.
///
/// GameStream uses hard CBR because its audio FEC needs fixed-size packets. This plane has no
/// FEC (`punktfunk_core::audio::AudioGapTracker` exists because a lost packet has nothing to
/// rebuild it from), so CBR would be a quality tax. Constrained VBR keeps the same average
/// bitrate and a bounded packet size.
fn native_encoder(
    channels: u8,
    tier: punktfunk_core::audio::AudioTier,
    layout: punktfunk_core::audio::AudioLayout,
) -> Result<crate::audio::OpusEnc, opus::Error> {
    let l = punktfunk_core::audio::layout_for(channels, layout);
    crate::audio::OpusEnc::new(
        l,
        l.bitrate_for(tier),
        crate::audio::RateControl::ConstrainedVbr,
    )
}

/// How one plane's run ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PlaneEnd {
    /// The session stopped, or the plane cannot go on.
    Done,
    /// A lossless plane's capture left the rate it promised.
    RateLost,
}

/// What the session hands its audio plane, built once at the spawn.
pub(super) struct PlaneArgs {
    pub conn: super::link::SessionLink,
    pub stop: Arc<AtomicBool>,
    pub audio_cap: AudioCapSlot,
    /// Negotiated: 2 / 6 = 5.1 / 8 = 7.1, wire order FL FR FC LFE RL RR SL SR.
    pub channels: u8,
    pub budget: punktfunk_core::audio::AudioBudget,
    /// The format `Welcome` stated — read back by the caller, never recomputed, so the
    /// promised wire and the sent wire cannot disagree.
    pub plane: super::handshake::AudioPlane,
    /// Owner of an isolated session's sink (`design/gamescope-multiuser.md`), which keeps it
    /// past this session: capture opens that sink and skips the shared park slot. `None` on the
    /// shared path and for a joiner. Linux-only.
    pub isolated: Option<Arc<crate::audio::IsolatedAudio>>,
    /// This session asked the host to go on playing (`CLIENT_CAP_KEEP_HOST_AUDIO`).
    pub keeps_host: bool,
    /// A `join` session taps the owner's sink instead of minting a second one of that name.
    pub tap: bool,
    /// This session's live-display record: the sink name goes here on every open, so a later
    /// joiner finds the one to tap.
    pub published: Arc<std::sync::Mutex<Option<String>>>,
    /// The owner's live-display slot, for a joiner on the shared path: the sink to tap appears
    /// there once the owner's capturer is open, which can be after this spawn.
    pub tap_from: Option<Arc<std::sync::Mutex<Option<String>>>>,
    /// Operator mute for THIS session (mgmt `PUT /session/{id}/audio`). Read per frame; the
    /// capturer and the sink stay up so the session sharing them keeps hearing.
    pub muted: Arc<AtomicBool>,
    /// Session totals for the summary. The per-window `SendStats` keeps resetting; these do
    /// not, because the thread outlives the summary that wants them.
    pub counters: Arc<crate::session_status::SessionCounters>,
    /// Where a lossless plane that lost its rate announces its Opus successor.
    pub audio_epochs:
        Option<tokio::sync::mpsc::UnboundedSender<punktfunk_core::quic::v2::msg::AudioConfig>>,
    /// The session runs `FEATURE_PCM_PARTS`: a PCM frame over one datagram leaves as parts.
    pub pcm_parts: bool,
}

/// [`run_plane`] on the session's plane. A lossless plane whose capture loses its rate runs on
/// as 48 kHz Opus when the client reopens on an `AudioConfig` (`audio_epochs`, which carries
/// it to the control stream before the first such datagram); else it ends, video going on.
/// `seq` numbers the first packet and runs on across the switch: the config anchors there. The
/// number after the last packet comes back. A client drops a number it has passed, so a second
/// run in one session starts there.
pub(super) fn audio_thread(args: PlaneArgs, mut seq: u32) -> u32 {
    args.counters.note_audio_started();
    let (mut plane, mut epoch) = (args.plane, 0u8);
    loop {
        let end = run_plane(&args, plane, &mut seq);
        let Some(tx) = args
            .audio_epochs
            .as_ref()
            .filter(|_| end == PlaneEnd::RateLost)
        else {
            return seq;
        };
        plane = plane.opus_fallback();
        epoch = epoch.wrapping_add(1);
        tracing::info!(
            first_seq = seq,
            "the lossless plane's capture changed rate — the session goes on as 48 kHz Opus"
        );
        if tx
            .send(plane.config(args.channels, epoch, seq, args.budget.redundancy))
            .is_err()
        {
            return seq;
        }
    }
}

/// One run's wire format and the frame geometry derived from it.
struct PlaneFormat {
    /// The plane's `Welcome::audio_codec`.
    codec: u8,
    pcm: bool,
    /// Interleaved channels, normalised (2 / 6 / 8).
    channels: u8,
    rate_hz: u32,
    bits: u8,
    /// Opus is the fixed 5 ms of `0xC9`; PCM's duration was negotiated from datagram size;
    /// `0xD4`'s is its access unit's label.
    frame_us: u32,
    /// Interleaved samples in one protocol frame (`pcm::samples_per_frame`). Exact on the
    /// 48 kHz family; floors on 44.1 / 88.2 / 176.4, so a frame is up to one sample/ch short
    /// of its label. Safe for sizing; wrong for timing — stamp pts from `frame_duration_ns`,
    /// not `frame_us`. On `0xD4`, whole blocks ([`bitstream::frame_samples`]).
    frame_len: usize,
    /// One protocol frame of wall time, from the real sample count so this clock and pts
    /// agree (0.23 % apart on 44.1 kHz).
    interval: std::time::Duration,
}

impl PlaneFormat {
    fn new(plane: super::handshake::AudioPlane, channels: u8) -> PlaneFormat {
        const OPUS_FRAME_US: u32 = 5_000;
        let channels = punktfunk_core::audio::normalize_channels(channels);
        let pcm = plane.is_pcm();
        let rate_hz = plane.capture_rate_hz();
        // `max(1)`: a zero frame would divide the pacer by nothing and emit empty frames at
        // infinite rate.
        let frame_us = if pcm || plane.is_bitstream() {
            (plane.frame_us as u32).max(1)
        } else {
            OPUS_FRAME_US
        };
        let frame_len = if plane.is_bitstream() {
            bitstream::frame_samples(plane.codec, frame_us) * usize::from(channels)
        } else {
            pcm::samples_per_frame(rate_hz, frame_us, channels)
        };
        // `max(1)`: a zero interval would spin the pacer; shortest ladder rung is 1 000 µs.
        let interval = std::time::Duration::from_nanos(
            pcm::frame_duration_ns(frame_len, rate_hz, channels).max(1),
        );
        PlaneFormat {
            codec: plane.codec,
            pcm,
            channels,
            rate_hz,
            bits: plane.bits,
            frame_us,
            frame_len,
            interval,
        }
    }

    fn bitstream(&self) -> bool {
        bitstream::is_bitstream(self.codec)
    }

    /// Wall time of `len` interleaved samples.
    fn duration(&self, len: usize) -> std::time::Duration {
        std::time::Duration::from_nanos(pcm::frame_duration_ns(len, self.rate_hz, self.channels))
    }

    /// Whether the plane goes on at the capture's `live_rate`. Never send a rate we did not get
    /// (`design/hi-res-audio.md`): probe-then-open is a race (hotplug, format change,
    /// renegotiate). PCM ends: the client is open at `rate_hz` and the plane cannot switch.
    /// Opus and `0xD4` warn once through `warned` and go on — 48 kHz, the capturer resamples.
    fn rate_holds(&self, live_rate: u32, warned: &std::sync::Once) -> bool {
        if live_rate == self.rate_hz {
            return true;
        }
        if self.pcm {
            tracing::warn!(
                promised_hz = self.rate_hz,
                capture_hz = live_rate,
                "the capture path changed rate under the lossless plane — ending it rather than \
                 mislabel the samples; video continues, and audio goes on as 48 kHz Opus where \
                 the client takes an audio change, else after a reconnect"
            );
            return false;
        }
        warned.call_once(|| {
            tracing::warn!(
                promised_hz = self.rate_hz,
                capture_hz = live_rate,
                "the capture path reports a rate other than the session's — the 48 kHz plane \
                 continues (it is 48 kHz by definition and the capturer resamples), but the \
                 sample clock and the wire clock will not agree if this is real"
            );
        });
        true
    }

    /// The run's opening line. Redundancy is on Opus only, whatever the budget (see [`WireEnc`]).
    fn log_streaming(
        &self,
        plane: super::handshake::AudioPlane,
        budget: punktfunk_core::audio::AudioBudget,
    ) {
        let opus = !self.pcm && !self.bitstream();
        tracing::info!(
            channels = self.channels,
            plane = match self.codec {
                punktfunk_core::quic::AUDIO_CODEC_AC3 => "0xD4 AC-3",
                punktfunk_core::quic::AUDIO_CODEC_EAC3 => "0xD4 E-AC-3",
                _ if self.pcm => "0xD3 PCM",
                _ => "0xC9 Opus",
            },
            lossless = self.pcm,
            rate_hz = self.rate_hz,
            bits = self.bits,
            frame_us = self.frame_us,
            // Meaningful only on the Opus plane — PCM has no tier and no rate control; its cost
            // is exactly `rate × bits × channels`. `0xD4` runs a fixed rate per layout.
            tier = budget.tier.as_str(),
            kbps = if self.bitstream() {
                bitstream::bitrate_kbps(self.codec, self.channels)
            } else if self.pcm {
                pcm::bitrate_kbps(self.rate_hz, self.bits, self.channels)
            } else {
                budget.kbps
            },
            redundancy = budget.redundancy && opus,
            layout = ?plane.layout,
            "punktfunk/1 audio streaming"
        );
    }
}

/// Operator capture gain (`PUNKTFUNK_AUDIO_GAIN`, default 1.0), a lift above the sink's full
/// volume. Read once per run: an operator setting, not a live control.
fn operator_gain() -> f32 {
    let gain = crate::audio::capture_gain();
    if gain != 1.0 {
        tracing::info!(
            gain,
            "audio: applying operator capture gain (soft-limited above \
             {}; headroom, not loudness)",
            punktfunk_core::audio::SOFT_LIMIT_KNEE
        );
    }
    gain
}

/// The omur stream for a `0xD4` plane coding `channels`: codec and blocks from the plane's
/// label, the rate from core's table. `Err` for a plane the handshake gate never grants.
pub(super) fn omur_config(
    plane: super::handshake::AudioPlane,
    channels: u8,
) -> Result<omur::Config, omur::Error> {
    use omur::{Blocks, Codec, Layout};
    let blocks = match bitstream::blocks_for(plane.codec, plane.frame_us.into()) {
        1 => Blocks::One,
        2 => Blocks::Two,
        3 => Blocks::Three,
        _ => Blocks::Six,
    };
    let codec = if plane.codec == punktfunk_core::quic::AUDIO_CODEC_AC3 {
        Codec::Ac3
    } else {
        Codec::Eac3 { blocks }
    };
    let layout = match channels {
        2 => Layout::Stereo,
        6 => Layout::Surround51,
        8 => Layout::Surround71,
        _ => return Err(omur::Error::Layout),
    };
    omur::Config::new(
        codec,
        layout,
        bitstream::bitrate_kbps(plane.codec, channels),
    )
}

/// How a frame becomes datagrams. Redundancy (`0xD2`) exists only on Opus: it is not defined
/// for `0xD3` or `0xD4`, there is no decoder for it there, and doubling a 1.4–33.9 Mbps plane
/// is not a budget. Handshake already refuses the bits; this is the send-side lock.
enum WireEnc {
    /// `payload` is sized exactly — `from_f32` appends, so it is cleared per frame. A 4 KB
    /// Opus guess is too small for 96/24 at the longest rungs. `parts`: the client joins
    /// `0xD5` parts, so a frame over one datagram is split, not refused.
    Pcm {
        bits: u8,
        payload: Vec<u8>,
        parts: bool,
    },
    Opus {
        enc: crate::audio::OpusEnc,
        /// 4096 covers 7.1 HQ ≈ 1.3 KB at 5 ms.
        out: Vec<u8>,
        redundancy: bool,
        /// The previous Opus bytes for the redundant plane. Cleared when continuity breaks,
        /// so it never advertises a predecessor the client's seq does not agree with.
        prev: Vec<u8>,
        /// A stuck encoder fails on every 5 ms frame (~200/s); the warn fires on powers of two.
        errs: u64,
    },
    /// One access unit per frame, a frame late: omur holds each frame for its lookahead.
    Bitstream {
        enc: Box<omur::Encoder>,
        config: omur::Config,
        /// Pts of the frame the encoder holds, which the next pull returns.
        pending_pts: Option<u64>,
        /// Rebuild the encoder before the next frame ([`WireEnc::forget_predecessor`]).
        reset: bool,
        errs: u64,
    },
}

impl WireEnc {
    /// No Opus encoder at all on the PCM or `0xD4` plane — there is nothing for it to do, and
    /// building one would make a libopus failure able to kill a session that does not use it.
    /// `pcm_parts` is the session's `FEATURE_PCM_PARTS`.
    fn open(
        fmt: &PlaneFormat,
        plane: super::handshake::AudioPlane,
        budget: punktfunk_core::audio::AudioBudget,
        pcm_parts: bool,
    ) -> Result<WireEnc> {
        if fmt.pcm {
            let bytes = pcm::frame_payload_bytes(fmt.rate_hz, fmt.bits, fmt.channels, fmt.frame_us);
            return Ok(WireEnc::Pcm {
                bits: fmt.bits,
                payload: Vec::with_capacity(bytes),
                parts: pcm_parts,
            });
        }
        if fmt.bitstream() {
            let config = omur_config(plane, fmt.channels).context("ac-3 encoder config")?;
            return Ok(WireEnc::Bitstream {
                enc: Box::new(omur::Encoder::new(config).context("ac-3 encoder")?),
                config,
                pending_pts: None,
                reset: false,
                errs: 0,
            });
        }
        Ok(WireEnc::Opus {
            enc: native_encoder(fmt.channels, budget.tier, plane.layout).context("opus encoder")?,
            out: vec![0u8; 4096],
            redundancy: budget.redundancy,
            prev: Vec::new(),
            errs: 0,
        })
    }

    /// `samples` as the datagrams of `seq` into `out`: one on Opus; on PCM one, or `0xD5` parts
    /// when the frame is over `max_datagram` and the client joins them; on `0xD4` an access
    /// unit's parts, or none while omur fills its lookahead. An encode error writes none and is
    /// counted; PCM cannot fail. `false`: the unit does not fit 15 parts of `max_datagram`.
    fn datagrams(
        &mut self,
        seq: u32,
        pts_ns: u64,
        samples: &[f32],
        max_datagram: usize,
        out: &mut Vec<Vec<u8>>,
    ) -> bool {
        use punktfunk_core::quic;
        out.clear();
        let (enc, buf, redundancy, prev, errs) = match self {
            WireEnc::Pcm {
                bits,
                payload,
                parts,
            } => {
                payload.clear();
                pcm::from_f32(samples, *bits, payload);
                if *parts && quic::AUDIO_PCM_HEADER + payload.len() > max_datagram {
                    let part = quic::encode_audio_pcm_part_datagram;
                    return split_unit(part, seq, pts_ns, payload, max_datagram, out);
                }
                out.push(quic::encode_audio_pcm_datagram(seq, pts_ns, payload));
                return true;
            }
            WireEnc::Bitstream {
                enc,
                config,
                pending_pts,
                reset,
                errs,
            } => {
                if std::mem::take(reset) {
                    // Never `Err`: `config` was built, so it constructs.
                    if let Ok(fresh) = omur::Encoder::new(*config) {
                        **enc = fresh;
                    }
                    *pending_pts = None;
                }
                // Capture order FL FR FC LFE RL RR SL SR is omur's WAV order (RL RR = BL BR).
                if let Err(e) = enc.push(samples) {
                    *errs += 1;
                    if errs.is_power_of_two() {
                        tracing::warn!(
                            error = %e,
                            count = *errs,
                            "ac-3 encode refused the frame — dropping it"
                        );
                    }
                    *reset = true;
                    return true;
                }
                let held = pending_pts.replace(pts_ns);
                let (Some(unit), Some(unit_pts)) = (enc.pull(), held) else {
                    return true;
                };
                let part = quic::encode_audio_bitstream_datagram;
                return split_unit(part, seq, unit_pts, unit.bytes, max_datagram, out);
            }
            WireEnc::Opus {
                enc,
                out: buf,
                redundancy,
                prev,
                errs,
            } => (enc, buf, *redundancy, prev, errs),
        };
        let n = match enc.encode_float(samples, buf) {
            Ok(n) => n,
            Err(e) => {
                *errs += 1;
                if errs.is_power_of_two() {
                    tracing::warn!(
                        error = %e,
                        count = *errs,
                        "opus encode failed — dropping audio frame"
                    );
                }
                return true;
            }
        };
        let opus = &buf[..n];
        if !redundancy {
            out.push(punktfunk_core::quic::encode_audio_datagram(
                seq, pts_ns, opus,
            ));
            return true;
        }
        out.push(punktfunk_core::quic::encode_audio_red_datagram(
            seq, pts_ns, opus, prev,
        ));
        // Recorded before send so the drop arm can clear it: a frame that never left must not
        // be advertised as `seq`'s predecessor.
        prev.clear();
        prev.extend_from_slice(opus);
        true
    }

    /// Continuity broke. Opus: the next redundant frame carries no predecessor. `0xD4`: the
    /// encoder is rebuilt before the next frame. It holds the previous frame for lookahead,
    /// which would leave after the hole under an old pts, and a passthrough sink would play it
    /// as stale audio. Lazy, since mute calls this every frame.
    fn forget_predecessor(&mut self) {
        match self {
            WireEnc::Opus { prev, .. } => prev.clear(),
            WireEnc::Bitstream { reset, .. } => *reset = true,
            WireEnc::Pcm { .. } => {}
        }
    }
}

/// One part of a unit as its datagram: `(seq, pts_ns, index, count, bytes)`, the `0xD4` or
/// `0xD5` encoder.
type PartEncoder = fn(u32, u64, u8, u8, &[u8]) -> Vec<u8>;

/// `unit` as `encode`'s parts of near-equal size into `out`, each with `seq` and `pts_ns`.
/// `max_datagram` is net of the `punktfunk/2` kind byte ([`super::link::SessionLink`] takes
/// it off). `false` when 15 parts cannot carry it.
fn split_unit(
    encode: PartEncoder,
    seq: u32,
    pts_ns: u64,
    unit: &[u8],
    max_datagram: usize,
    out: &mut Vec<Vec<u8>>,
) -> bool {
    let room = max_datagram.saturating_sub(punktfunk_core::quic::AUDIO_BITSTREAM_HEADER);
    if room == 0 {
        return false;
    }
    let parts = unit.len().div_ceil(room);
    if !(1..=15).contains(&parts) {
        return false;
    }
    // At most `parts` chunks of at most `room` bytes.
    let part = unit.len().div_ceil(parts);
    let count = unit.len().div_ceil(part) as u8;
    for (index, bytes) in unit.chunks(part).enumerate() {
        out.push(encode(seq, pts_ns, index as u8, count, bytes));
    }
    true
}

/// Sleep between checks of a full datagram buffer. Each check takes quinn's connection lock,
/// which the driver needs to drain the buffer.
const ROOM_POLL: std::time::Duration = std::time::Duration::from_micros(100);

/// Whether the datagram buffer (`space`) has room for all of `parts`, checked again every
/// [`ROOM_POLL`] for up to `wait`. The buffer evicts its oldest datagram once full, which after
/// a back-to-back frame is a part of that frame, so on `false` the caller drops this frame
/// whole.
fn parts_have_room(
    space: impl Fn() -> Option<usize>,
    parts: &[Vec<u8>],
    wait: std::time::Duration,
) -> bool {
    // Each part leaves under a one-byte kind and costs the buffer its own record; the room
    // the connection reports is already net of one record.
    let record = punktfunk_core::config::DATAGRAM_QUEUE_OVERHEAD;
    let need = (parts.iter().map(|d| d.len() + 1 + record).sum::<usize>()).saturating_sub(record);
    let t0 = std::time::Instant::now();
    while space().is_some_and(|free| free < need) {
        if t0.elapsed() >= wait {
            return false;
        }
        std::thread::sleep(ROOM_POLL);
    }
    true
}

/// Whether a PCM frame has to wait for buffer room before it is queued: one in parts, or one
/// datagram the buffer cannot hold twice, which would evict the frame before it.
fn needs_room(frame: &[Vec<u8>]) -> bool {
    use punktfunk_core::config::{DATAGRAM_QUEUE_OVERHEAD, DATAGRAM_SEND_BUFFER};
    let queued = |d: &Vec<u8>| d.len() + 1 + DATAGRAM_QUEUE_OVERHEAD;
    frame.len() > 1 || frame.iter().any(|d| queued(d) * 2 > DATAGRAM_SEND_BUFFER)
}

/// The wire side of one run: the sequence, departures scored per stats window, refused drops.
struct Egress {
    /// Survives reopens and a plane switch, so the client sees a gap, not a restart.
    seq: u32,
    /// `late` is "missed the slot by a whole protocol frame"; PCM frames can be 1 ms, so an
    /// Opus 5 ms constant would miss every slot and report zero.
    stats: crate::audio::capture_policy::SendStats,
    frame_us: u32,
    window_at: std::time::Instant,
    last_departure: Option<std::time::Instant>,
    /// Datagrams the wire refused, for the session. Counted: PCM has no PLC to hide a drop.
    oversized_drops: u64,
    /// Frames in parts the datagram buffer had no room for, for the session.
    congested_drops: u64,
    /// The last frame in parts found no room; until one fits, a frame checks once.
    stalled: bool,
    /// How far past its deadline the current wake came back.
    oversleep: std::time::Duration,
    /// The queue held less than a frame before the chunk the current wake brought.
    starved: bool,
    /// This window's late frames that a late wake explains, and those that waited for capture.
    late_wake: u64,
    late_capture: u64,
    max_oversleep_us: u64,
}

impl Egress {
    fn new(seq: u32, frame_us: u32) -> Egress {
        Egress {
            seq,
            stats: crate::audio::capture_policy::SendStats::new(frame_us),
            frame_us,
            window_at: std::time::Instant::now(),
            last_departure: None,
            oversized_drops: 0,
            congested_drops: 0,
            stalled: false,
            oversleep: std::time::Duration::ZERO,
            starved: false,
            late_wake: 0,
            late_capture: 0,
            max_oversleep_us: 0,
        }
    }

    /// A wait for capture came back `oversleep` past the deadline it asked for; `starved`: the
    /// queue held less than a frame before the chunk it brought.
    fn woke(&mut self, oversleep: std::time::Duration, starved: bool) {
        self.oversleep = oversleep;
        self.starved = starved;
        self.max_oversleep_us = self.max_oversleep_us.max(oversleep.as_micros() as u64);
    }

    /// Datagram `seq` left at `now`: scored against its slot and the previous departure. A late
    /// frame goes to the wake when the wake overslept half the miss or more, else to capture
    /// when the queue was starved. The rest waited on the send itself.
    fn departed(
        &mut self,
        now: std::time::Instant,
        late: std::time::Duration,
        infilled: bool,
        counters: &crate::session_status::SessionCounters,
    ) {
        self.seq = self.seq.wrapping_add(1);
        let was_late = self.stats.observe_departure(
            late,
            self.last_departure.map(|t| now.duration_since(t)),
            infilled,
        );
        counters.note_audio_frame(late, infilled, was_late);
        if was_late && self.oversleep * 2 >= late {
            self.late_wake += 1;
        } else if was_late && self.starved {
            self.late_capture += 1;
        }
        self.last_departure = Some(now);
    }

    /// One oversized frame, not the plane: `seq` advances so the client sees a gap and conceals
    /// it. Persistent means `audio_frame_us` was sized against a datagram budget this path
    /// lacks (see `handshake::pcm_datagram`).
    fn refused(&mut self, fmt: &PlaneFormat, conn: &super::link::SessionLink) {
        self.oversized_drops += 1;
        if self.oversized_drops.is_power_of_two() {
            tracing::warn!(
                count = self.oversized_drops,
                frame_us = fmt.frame_us,
                rate_hz = fmt.rate_hz,
                bits = fmt.bits,
                max_datagram = conn.max_datagram_size(),
                "audio datagram rejected as too large — dropping the frame and \
                 continuing (the session's negotiated audio frame does not fit this \
                 path's datagram size)"
            );
        }
        self.seq = self.seq.wrapping_add(1);
    }

    /// Whether a frame's `parts` fit the datagram buffer (`space`). The first frame of a stall
    /// waits up to `interval` for room; while the buffer stays full, each later frame checks
    /// once. One that does not fit is dropped through [`Self::congested`].
    fn parts_fit(
        &mut self,
        space: impl Fn() -> Option<usize>,
        parts: &[Vec<u8>],
        interval: std::time::Duration,
    ) -> bool {
        let wait = if self.stalled {
            std::time::Duration::ZERO
        } else {
            interval
        };
        self.stalled = !parts_have_room(space, parts, wait);
        if self.stalled {
            self.congested();
        }
        !self.stalled
    }

    /// A frame the datagram buffer had no room for within one frame's time: the connection is
    /// not draining. `seq` advances so the client sees a gap and conceals it.
    fn congested(&mut self) {
        self.congested_drops += 1;
        if self.congested_drops.is_power_of_two() {
            tracing::warn!(
                count = self.congested_drops,
                "no room in the datagram buffer for an audio frame — dropping it and \
                 continuing (the connection is not draining)"
            );
        }
        self.seq = self.seq.wrapping_add(1);
    }

    /// Every `STATS_EVERY`, one line for the window, then a fresh window. Same window as the
    /// capture line so they read as a pair: holes at the tap with clean departures means the
    /// host delivered everything it had. `late_wake`, `late_capture` and `max_oversleep_ms` say
    /// whether late frames waited on this thread's wake or on capture; `rate_ppm` and
    /// `rate_resets` whether the schedule follows the capture clock.
    fn log_window(&mut self, pacer: &mut Pacer) {
        if self.window_at.elapsed() < crate::audio::capture_policy::STATS_EVERY {
            return;
        }
        tracing::info!(
            sent = self.stats.sent,
            infilled = self.stats.infilled,
            late = self.stats.late,
            late_wake = self.late_wake,
            late_capture = self.late_capture,
            max_late_ms = self.stats.max_late_ms(),
            max_oversleep_ms = self.max_oversleep_us / 1_000,
            max_spacing_ms = self.stats.max_spacing_ms(),
            reanchors = self.stats.reanchors,
            rate_ppm = pacer.rate_ppm(),
            rate_resets = std::mem::take(&mut pacer.rate_resets),
            // Cumulative for the session (the rest of this line resets per window):
            // a total answers "did this ever happen". Zero on a healthy session.
            oversized_drops = self.oversized_drops,
            congested_drops = self.congested_drops,
            "audio egress"
        );
        // Keep this session's `frame_us`. `Default` would zero it, and every
        // departure would then count as late by a whole frame.
        self.stats = crate::audio::capture_policy::SendStats::new(self.frame_us);
        (self.late_wake, self.late_capture, self.max_oversleep_us) = (0, 0, 0);
        self.window_at = std::time::Instant::now();
    }
}

/// Desktop capture → `plane` (Opus on `AUDIO_MAGIC`/`AUDIO_RED_MAGIC`, PCM on
/// `AUDIO_PCM_MAGIC`, AC-3 / E-AC-3 on `AUDIO_BITSTREAM_MAGIC`) at the negotiated channel count.
/// Capturer comes from and returns to [`AudioCapSlot`] through a [`CaptureLease`]; [`Pacer`]
/// decides when each frame leaves, [`FrameAssembler`] builds it, [`WireEnc`] encodes it and
/// [`Egress`] scores its departure. `seq` is the wire sequence, left where this run stopped:
/// one per frame, or per access unit on `0xD4`.
fn run_plane(args: &PlaneArgs, plane: super::handshake::AudioPlane, seq_io: &mut u32) -> PlaneEnd {
    let fmt = PlaneFormat::new(plane, args.channels);
    // Same boost as the video loop; this thread needs it more: a stall on 5 ms datagrams
    // is a click, not a presentation slip.
    pf_frame::thread_qos::boost_thread_priority(true);
    let route = CaptureRoute {
        isolated: args.isolated.clone(),
        keeps_host: args.keeps_host,
        tap: args.tap,
        tap_from: args.tap_from.clone(),
        published: args.published.clone(),
    };
    let mut lease = CaptureLease::new(fmt.channels as u32, fmt.rate_hz, route);
    let stopped = || args.stop.load(Ordering::SeqCst);
    lease.open(&args.audio_cap, stopped);
    let mut wire = match WireEnc::open(&fmt, plane, args.budget, args.pcm_parts) {
        Ok(w) => w,
        Err(e) => {
            tracing::warn!(
                error = %format!("{e:#}"),
                "audio encoder did not open — the session continues without audio"
            );
            lease.park(&args.audio_cap);
            return PlaneEnd::Done;
        }
    };
    let mut datagrams: Vec<Vec<u8>> = Vec::new();
    let mut asm = FrameAssembler::new(fmt.rate_hz, fmt.channels, fmt.frame_len, operator_gain());
    let mut acc: Vec<f32> = Vec::with_capacity(fmt.frame_len * 4);
    let mut pacer = Pacer::new(
        fmt.frame_us,
        fmt.frame_len,
        fmt.interval,
        std::time::Instant::now(),
    );
    // Sample clock (see [`PtsClock`]); the pacer keeps the seed off the wire until the first
    // real send.
    let mut clock = PtsClock::new(fmt.rate_hz, fmt.channels);
    let mut egress = Egress::new(*seq_io, fmt.frame_us);
    // The Opus plane's capture-rate warning fires at most once per session — the condition is
    // re-tested a few hundred times a second, and it is a statement about the capturer, not an
    // event.
    let rate_mismatch_warned = std::sync::Once::new();
    if lease.is_live() {
        fmt.log_streaming(plane, args.budget);
    }
    let mut end = PlaneEnd::Done;
    'session: while !args.stop.load(Ordering::SeqCst) {
        match lease.ready(stopped) {
            Ready::Live => {}
            Ready::Down => continue,
            Ready::Reopened => {
                // The partial frame straddles the gap, and the predecessor is invalid across
                // it: the client would splice pre-gap audio onto the new stream. The new
                // capture starts mid-waveform, so it fades in as after a hole.
                acc.clear();
                wire.forget_predecessor();
                asm.fade_in_next();
            }
        }
        // Checked every pass: PipeWire may not know its rate at open.
        if !fmt.rate_holds(lease.live().sample_rate(), &rate_mismatch_warned) {
            end = PlaneEnd::RateLost;
            break;
        }
        // Wake on a chunk or the next owed slot, whichever first. Waiting only on capture
        // would make a hole cost more than the audio it swallowed — see [`InfillPolicy`].
        let asked = std::time::Instant::now();
        let wake = pacer.wake_budget(asked, acc.len());
        let Some(chunk) = lease.next_chunk(Some(wake)) else {
            continue;
        };
        egress.woke(
            std::time::Instant::now().saturating_duration_since(asked + wake),
            !chunk.is_empty() && acc.len() < fmt.frame_len,
        );
        if !chunk.is_empty() {
            let quantum = fmt.duration(chunk.len());
            if pacer.on_chunk(std::time::Instant::now(), chunk.len(), quantum) {
                acc.clear();
                wire.forget_predecessor();
            }
            // Anchor on this chunk's arrival. PipeWire hands already-captured audio, so
            // the newest sample is ~now. Re-deriving each chunk ties pts to the device
            // cadence instead of accumulating graph drift.
            let arrival_ns = now_ns();
            acc.extend_from_slice(&chunk);
            let queued_frames = (acc.len() / fmt.channels as usize) as u64;
            // Session rate, not the 48 kHz module constant: at 96 kHz that divisor would
            // put the anchor a whole buffer occupancy too early.
            let anchor =
                arrival_ns.saturating_sub(queued_frames * 1_000_000_000 / fmt.rate_hz as u64);
            // Never step backwards — and see [`PtsClock::reanchor`] for why that asymmetry is
            // exactly what makes a fast clock unrecoverable and the sample-exact stamp mandatory.
            clock.reanchor(anchor);
        }
        lease.recycle(chunk);
        pacer.wake();
        loop {
            let now = std::time::Instant::now();
            let Release {
                slot,
                late,
                reanchored,
            } = pacer.release(now, acc.len());
            if reanchored {
                egress.stats.observe_reanchor();
                args.counters.note_audio_reanchor();
            }
            let Some(frame) = asm.next(slot, &mut acc) else {
                break;
            };
            let infilled = frame.infilled;
            // Charge the frame's real sample count, never `frame_us` (a label on 44.1 kHz
            // that would run 2.3 ms/s fast), so the stamp matches the buffer we send. See
            // [`PtsClock`].
            let pts_ns = clock.pts_ns();
            clock.advance(frame.samples.len());
            // Muted: drop the frame before it costs an encode or a datagram. The clock
            // advanced, so unmute resumes at the right pts; `seq` does not, so the client
            // reads a pause rather than loss. The predecessor a RED frame would advertise
            // is from before the silence — clear it, and fade back in like a capture hole.
            if args.muted.load(Ordering::SeqCst) {
                wire.forget_predecessor();
                asm.fade_in_next();
                continue;
            }
            // No datagrams for the rest of the connection: the send arm below would say so
            // once a datagram is built, but `0xD4` builds none without a size.
            let Some(max_datagram) = args.conn.max_datagram_size() else {
                tracing::info!(
                    "the datagram path is unavailable — ending the audio plane for this \
                     session (video continues)"
                );
                break 'session;
            };
            let mut refused = !wire.datagrams(
                egress.seq,
                pts_ns,
                frame.samples,
                max_datagram,
                &mut datagrams,
            );
            if datagrams.is_empty() && !refused {
                continue;
            }
            // A large PCM frame queues whole or not at all, within one frame's time.
            if fmt.pcm
                && needs_room(&datagrams)
                && !egress.parts_fit(|| args.conn.datagram_space(), &datagrams, fmt.interval)
            {
                datagrams.clear();
                continue;
            }
            // Three `DatagramSend` outcomes; only `Unavailable` ends the audio plane. A
            // unit's parts share `seq`: one refused part drops the rest of the unit.
            for d in datagrams.drain(..) {
                match args.conn.send_datagram(d) {
                    super::link::DatagramSend::Sent => {}
                    super::link::DatagramSend::TooLarge => {
                        refused = true;
                        break;
                    }
                    // Datagrams disabled for the rest of the connection. End the audio plane
                    // (capturer parked below; video continues) rather than pacing a wire that
                    // cannot take it. Logged once: this arm breaks.
                    super::link::DatagramSend::Unavailable => {
                        tracing::info!(
                            "the datagram path is unavailable — ending the audio plane for \
                             this session (video continues)"
                        );
                        break 'session;
                    }
                }
            }
            if refused {
                egress.refused(&fmt, &args.conn);
                wire.forget_predecessor();
                continue;
            }
            // `now` is from the top of this iteration — one clock read cheaper, ~200/s.
            egress.departed(now, late, infilled, &args.counters);
            // From here there is a continuity worth protecting, and `clock` has a real
            // anchor to continue from — both preconditions for synthesizing anything.
            pacer.sent();
        }
        egress.log_window(&mut pacer);
    }
    lease.park(&args.audio_cap);
    *seq_io = egress.seq;
    end
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    const MS: fn(u64) -> Duration = Duration::from_millis;

    /// An E-AC-3 5.1 unit leaves a frame late, in parts under one seq and the pts of the frame
    /// it codes. A broken continuity restarts that lag; 15 parts is the ceiling.
    #[test]
    fn a_bitstream_unit_leaves_a_frame_late_in_parts() {
        use punktfunk_core::audio::bitstream::AUDIO_BITSTREAM_EAC3;
        use punktfunk_core::quic::{decode_audio_bitstream_datagram, AUDIO_BITSTREAM_HEADER};
        const DGRAM: usize = 600;
        const MS_NS: u64 = 1_000_000;
        let (plane, channels) = super::super::handshake::resolve_bitstream_plane(
            AUDIO_BITSTREAM_EAC3,
            6,
            40_000,
            Some(DGRAM),
        )
        .unwrap();
        let fmt = PlaneFormat::new(plane, channels);
        assert_eq!((fmt.frame_len, fmt.interval), (768 * 6, MS(16)));
        let budget = punktfunk_core::audio::AudioBudget {
            tier: Default::default(),
            redundancy: true,
            kbps: 0,
        };
        let mut wire = WireEnc::open(&fmt, plane, budget, false).unwrap();
        let unit_bytes = match &wire {
            WireEnc::Bitstream { config, .. } => config.frame_bytes(),
            _ => panic!("not the 0xD4 arm"),
        };
        let parts = unit_bytes.div_ceil(DGRAM - AUDIO_BITSTREAM_HEADER);
        let unit = |out: &[Vec<u8>], seq: u32, pts: u64| {
            assert_eq!(out.len(), parts);
            let mut au = Vec::new();
            for (i, d) in out.iter().enumerate() {
                assert!(d.len() <= DGRAM);
                let (s, p, index, count, bytes) = decode_audio_bitstream_datagram(d).unwrap();
                assert_eq!((s, p, index as usize, count as usize), (seq, pts, i, parts));
                au.extend_from_slice(bytes);
            }
            au
        };
        let silence = vec![0.0f32; fmt.frame_len];
        let mut out = Vec::new();
        assert!(wire.datagrams(0, 0, &silence, DGRAM, &mut out));
        assert!(out.is_empty(), "the first frame fills the lookahead");
        assert!(wire.datagrams(0, 16 * MS_NS, &silence, DGRAM, &mut out));
        let au = unit(&out, 0, 0);
        assert_eq!(au.len(), unit_bytes);
        assert_eq!(au[..2], [0x0B, 0x77], "the sync word");
        assert!(wire.datagrams(1, 32 * MS_NS, &silence, DGRAM, &mut out));
        unit(&out, 1, 16 * MS_NS);
        wire.forget_predecessor();
        assert!(wire.datagrams(2, 48 * MS_NS, &silence, DGRAM, &mut out));
        assert!(
            out.is_empty(),
            "a rebuilt encoder fills its lookahead again"
        );

        let part: PartEncoder = punktfunk_core::quic::encode_audio_bitstream_datagram;
        assert!(!split_unit(part, 0, 0, &au, 50, &mut out), "36 parts");
        assert!(!split_unit(
            part,
            0,
            0,
            &au,
            AUDIO_BITSTREAM_HEADER,
            &mut out
        ));
        assert!(out.is_empty());
    }

    /// The plane `resolve_audio_plane` grants 96 kHz/24-bit 5.1 to a client that joins parts.
    fn parted_plane(max_datagram: usize) -> (PlaneFormat, super::super::handshake::AudioPlane) {
        let plane = super::super::handshake::resolve_audio_plane(
            true,
            true,
            96_000,
            pcm::BITS_24,
            6,
            crate::audio::CaptureRate::Declared,
            200_000,
            Some(max_datagram),
            true,
        );
        assert_eq!((plane.is_pcm(), plane.frame_us), (true, 2000));
        (PlaneFormat::new(plane, 6), plane)
    }

    fn budget() -> punktfunk_core::audio::AudioBudget {
        punktfunk_core::audio::AudioBudget {
            tier: Default::default(),
            redundancy: false,
            kbps: 0,
        }
    }

    /// A PCM frame over one datagram leaves as `0xD5` parts that join into the `0xD3`
    /// payload. One that fits stays `0xD3`; without the client's bit nothing is split.
    #[test]
    fn a_pcm_frame_over_one_datagram_leaves_in_parts() {
        use punktfunk_core::quic::{decode_audio_pcm_datagram, decode_audio_pcm_part_datagram};
        const DGRAM: usize = 1433;
        let (fmt, plane) = parted_plane(DGRAM);
        let samples: Vec<f32> = (0..fmt.frame_len)
            .map(|i| (i as f32 * 0.01).sin() * 0.5)
            .collect();
        let mut whole = Vec::new();
        pcm::from_f32(&samples, pcm::BITS_24, &mut whole);
        assert_eq!(whole.len(), 3456);

        let mut wire = WireEnc::open(&fmt, plane, budget(), true).unwrap();
        let mut out = Vec::new();
        assert!(wire.datagrams(9, 77, &samples, DGRAM, &mut out));
        assert_eq!(out.len(), 3);
        let mut joined = Vec::new();
        for (i, d) in out.iter().enumerate() {
            assert!(d.len() <= DGRAM);
            let (seq, pts, index, count, bytes) = decode_audio_pcm_part_datagram(d).unwrap();
            assert_eq!((seq, pts, index as usize, count), (9, 77, i, 3));
            joined.extend_from_slice(bytes);
        }
        assert_eq!(joined, whole, "the parts are the 0xD3 payload");

        // A path that carries the frame whole gets the plain datagram.
        assert!(wire.datagrams(10, 78, &samples, 4000, &mut out));
        assert_eq!(out.len(), 1);
        assert_eq!(decode_audio_pcm_datagram(&out[0]).unwrap().2, &whole[..]);

        // An older client: one datagram, which the wire then refuses.
        let mut plain = WireEnc::open(&fmt, plane, budget(), false).unwrap();
        assert!(plain.datagrams(11, 79, &samples, DGRAM, &mut out));
        assert_eq!(out.len(), 1);
        assert!(out[0].len() > DGRAM);
    }

    /// A client whose adapter carries 9000-byte frames. Built here because a loopback dial
    /// never advertises them.
    fn jumbo_client() -> quinn::Endpoint {
        use punktfunk_core::{quic::v2::registry::ALPN, tls};
        let verify = tls::PinVerify::new(None);
        let mut crypto = tls::pinned_builder(verify).unwrap().with_no_client_auth();
        crypto.alpn_protocols = vec![ALPN.to_vec()];
        let crypto = quinn::crypto::rustls::QuicClientConfig::try_from(crypto).unwrap();
        let mut config = quinn::EndpointConfig::default();
        config.max_udp_payload_size(8972).unwrap();
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        let runtime = Arc::new(quinn::TokioRuntime);
        let mut client = quinn::Endpoint::new(config, None, socket, runtime).unwrap();
        client.set_default_client_config(quinn::ClientConfig::new(Arc::new(crypto)));
        client
    }

    /// The host's link to `client` over loopback once its path carries `mtu`, and the handles
    /// that keep it open.
    async fn link_to(
        client: quinn::Endpoint,
        mtu: u16,
    ) -> (super::super::link::SessionLink, impl Sized) {
        let server =
            punktfunk_core::quic::endpoint::server("127.0.0.1:0".parse().unwrap()).unwrap();
        let addr = server.local_addr().unwrap();
        let (far, conn) = tokio::join!(
            async { client.connect(addr, "punktfunk").unwrap().await.unwrap() },
            async { server.accept().await.unwrap().await.unwrap() },
        );
        let t0 = Instant::now();
        while conn.stats().path.current_mtu < mtu {
            assert!(t0.elapsed() < Duration::from_secs(30), "the MTU climbs");
            tokio::time::sleep(MS(5)).await;
        }
        let socket = Arc::new(std::net::UdpSocket::bind("127.0.0.1:0").unwrap());
        let v2 = Arc::new(super::super::link::V2Link::new(conn.clone(), socket));
        let link = super::super::link::SessionLink::QuicV2(conn, v2);
        (link, (server, client, far))
    }

    /// Every lossless format a jumbo path is granted leaves in frames the connection takes: the
    /// send buffer, not the path, is what bounds a datagram there.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_lossless_format_leaves_on_a_jumbo_path() {
        let (link, _open) = link_to(jumbo_client(), 8972).await;
        let max_datagram = link.max_datagram_size();
        for rate_hz in [44_100, 48_000, 88_200, 96_000, 176_400] {
            for bits in [pcm::BITS_16, pcm::BITS_24] {
                for channels in [2, 6, 8] {
                    let plane = super::super::handshake::resolve_audio_plane(
                        true,
                        true,
                        rate_hz,
                        bits,
                        channels,
                        crate::audio::CaptureRate::Declared,
                        1_000_000,
                        max_datagram,
                        true,
                    );
                    let what = format!("{rate_hz} Hz {bits}-bit {channels} channels");
                    // The one format no frame length carries stays Opus.
                    let too_big = (rate_hz, bits, channels) == (176_400, pcm::BITS_24, 8);
                    assert_eq!(plane.is_pcm(), !too_big, "{what}");
                    if too_big {
                        continue;
                    }
                    let fmt = PlaneFormat::new(plane, channels);
                    let mut wire = WireEnc::open(&fmt, plane, budget(), true).unwrap();
                    let (silence, mut out) = (vec![0.0f32; fmt.frame_len], Vec::new());
                    assert!(wire.datagrams(0, 0, &silence, max_datagram.unwrap(), &mut out));
                    for d in out {
                        let len = d.len();
                        let sent = matches!(
                            link.send_datagram(d),
                            super::super::link::DatagramSend::Sent
                        );
                        assert!(sent, "{what}: {} us, {len} B", fmt.frame_us);
                    }
                }
            }
        }
    }

    /// Frames sent back to back over a real connection all leave whole: the sender waits for
    /// buffer room, where the buffer would otherwise evict the frame before. Counted at the
    /// sender: a datagram the network loses is not this test's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn back_to_back_pcm_frames_all_leave() {
        const FRAMES: u32 = 40;
        let plain = punktfunk_core::quic::endpoint::client_insecure().unwrap();
        // The same frame in parts, and whole in one datagram.
        for (client, mtu) in [(plain, 1200), (jumbo_client(), 8972)] {
            let (link, _open) = link_to(client, mtu).await;
            let sender = link.quic().clone();
            // The audio thread is a plain thread; so is this sender.
            let queued = tokio::task::spawn_blocking(move || {
                // A loaded test box drains slowly; the wait is the thing under test.
                let wait = Duration::from_secs(30);
                let max_datagram = link.max_datagram_size().unwrap();
                let (fmt, plane) = parted_plane(max_datagram);
                let mut wire = WireEnc::open(&fmt, plane, budget(), true).unwrap();
                let silence = vec![0.0f32; fmt.frame_len];
                let (mut out, mut queued) = (Vec::new(), 0u64);
                for seq in 0..FRAMES {
                    assert!(wire.datagrams(seq, 0, &silence, max_datagram, &mut out));
                    assert_eq!(out.len() > 1, mtu < 8972, "{max_datagram} B a datagram");
                    queued += out.len() as u64;
                    assert!(
                        !needs_room(&out) || parts_have_room(|| link.datagram_space(), &out, wait),
                        "the connection drains"
                    );
                    for d in out.drain(..) {
                        assert!(matches!(
                            link.send_datagram(d),
                            super::super::link::DatagramSend::Sent
                        ));
                    }
                }
                // Empty again: every datagram left, or was evicted. An empty buffer reports its
                // size less one record, which also pins quinn's accounting the sizing relies on.
                use punktfunk_core::config::{DATAGRAM_QUEUE_OVERHEAD, DATAGRAM_SEND_BUFFER};
                let empty = Some(DATAGRAM_SEND_BUFFER - DATAGRAM_QUEUE_OVERHEAD);
                let t0 = Instant::now();
                while link.datagram_space() != empty {
                    assert!(t0.elapsed() < wait, "the connection drains");
                    std::thread::yield_now();
                }
                queued
            })
            .await
            .unwrap();
            assert_eq!(
                sender.stats().frame_tx.datagram,
                queued,
                "mtu {mtu}: a datagram the buffer evicted never leaves"
            );
        }
    }

    /// A full datagram buffer is re-checked after a sleep, not in a spin, for one frame. While
    /// it stays full each later frame checks once; a frame that fits ends the stall.
    #[test]
    fn a_full_datagram_buffer_costs_one_check_per_frame_once_stalled() {
        use std::cell::Cell;
        let (full, checks) = (Cell::new(true), Cell::new(0u32));
        let space = || {
            checks.set(checks.get() + 1);
            Some(if full.get() { 0 } else { 1 << 20 })
        };
        let parts = vec![vec![0u8; 1200]; 3];
        let wait = MS(50);
        let mut egress = Egress::new(0, 2_000);
        let frame = |e: &mut Egress| {
            checks.set(0);
            (e.parts_fit(space, &parts, wait), checks.get())
        };
        let (fit, n) = frame(&mut egress);
        // A sleep never ends early: 50 ms of 100 µs steps is at most 500 more checks.
        assert!(!fit && (2..=502).contains(&n), "{n} checks");
        assert_eq!(frame(&mut egress), (false, 1), "stalled: one check");
        full.set(false);
        assert_eq!(frame(&mut egress), (true, 1));
        full.set(true);
        let (fit, n) = frame(&mut egress);
        assert!(!fit && n >= 2, "a new stall waits again: {n} checks");
        assert_eq!((egress.congested_drops, egress.seq), (3, 3));
    }

    /// A late frame goes to the wake that overslept, else to capture when the queue was short
    /// of a frame. A frame held by the send itself goes to neither.
    #[test]
    fn a_late_frame_is_charged_to_its_cause() {
        let counters = crate::session_status::SessionCounters::default();
        let mut e = Egress::new(0, 5_000);
        let t = Instant::now();
        e.woke(MS(5), false);
        e.departed(t, MS(6), false, &counters);
        e.woke(Duration::ZERO, true);
        e.departed(t, MS(6), false, &counters);
        e.departed(t, MS(1), false, &counters);
        e.woke(Duration::ZERO, false);
        e.departed(t, MS(6), false, &counters);
        assert_eq!((e.stats.late, e.late_wake, e.late_capture), (3, 1, 1));
        assert_eq!(e.max_oversleep_us, 5_000);
    }

    /// The number this clock exists for, pinned exactly.
    ///
    /// One second of "5 ms" frames at 44 100 Hz stereo: 200 frames × 440 interleaved
    /// samples = 88 000 samples = 997 732 426 ns. The rung is labelled 1 000 000 000 ns
    /// because 44 100 divides none of the seven ladder rungs and `samples_per_frame`
    /// floors 220.5 to 220 per channel. Advancing `frame_us * 1000` instead invents
    /// 2 267 574 ns every second (2 272 ppm).
    #[test]
    fn the_clock_counts_samples_and_not_nominal_frames() {
        let (rate, us, ch) = (44_100u32, 5_000u32, 2u8);
        let n = pcm::samples_per_frame(rate, us, ch);
        assert_eq!(n, 440, "220 samples per channel, not 220.5");

        let mut c = PtsClock::new(rate, ch);
        let frames = 1_000_000 / us as u64; // 200
        for _ in 0..frames {
            c.advance(n);
        }
        let real_ns = c.pts_ns();
        assert_eq!(real_ns, 997_732_426, "88 000 samples at 44 100 Hz stereo");

        // What the nominal advance would have claimed, and the gap between the two.
        let nominal_ns = frames * us as u64 * 1_000;
        assert_eq!(nominal_ns - real_ns, 2_267_574, "invented ns per second");
        let fast_ppm = (nominal_ns - real_ns) * 1_000_000 / real_ns;
        assert_eq!(fast_ppm, 2_272, "the nominal clock runs this many ppm fast");

        // Drift is cumulative: an hour is 8.2 s of invented time. Re-anchor only moves
        // forward, so the client's A/V sync chases it to the end.
        let hour = 3_600 * (nominal_ns - real_ns) / 1_000_000;
        assert_eq!(hour, 8_163, "ms of drift over an hour");
    }

    /// Summing floored per-frame durations is also fine; this pins the difference so the
    /// choice stays on the record. Under 1 ns/frame against the running total — four
    /// orders of magnitude below what the nominal advance invents.
    #[test]
    fn a_running_total_beats_summing_floored_frames_by_a_hair() {
        let (rate, us, ch) = (44_100u32, 5_000u32, 2u8);
        let n = pcm::samples_per_frame(rate, us, ch);
        let frames = 200u64;
        let mut c = PtsClock::new(rate, ch);
        for _ in 0..frames {
            c.advance(n);
        }
        let summed = frames * pcm::frame_duration_ns(n, rate, ch);
        let total = c.pts_ns();
        assert!(
            total >= summed && total - summed < frames,
            "{total} vs {summed}"
        );
    }

    /// On the 48 kHz family a rung IS a duration, so this clock and `frame_us * 1000` are
    /// bit-identical. An Opus session's timestamps must not move by a nanosecond.
    #[test]
    fn the_48k_family_is_bit_identical_to_the_nominal_advance() {
        for (rate, ch) in [(48_000u32, 2u8), (48_000, 6), (48_000, 8), (96_000, 2)] {
            for us in pcm::FRAME_US_LADDER {
                let n = pcm::samples_per_frame(rate, us, ch);
                let mut c = PtsClock::new(rate, ch);
                for i in 1..=400u64 {
                    c.advance(n);
                    assert_eq!(
                        c.pts_ns(),
                        i * us as u64 * 1_000,
                        "{rate} Hz/{ch}ch at {us} µs, frame {i}"
                    );
                }
            }
        }
    }

    /// The fold that keeps the running total bounded must be invisible: it moves whole seconds
    /// from the sample count into the base, and `rate × channels` samples are exactly 1e9 ns at
    /// every rate the plane carries. Run long enough to fold many times, on a rate that divides
    /// nothing.
    #[test]
    fn folding_whole_seconds_does_not_move_the_clock() {
        for (rate, ch) in [(44_100u32, 2u8), (176_400, 8), (88_200, 6), (96_000, 2)] {
            let n = pcm::samples_per_frame(rate, 1_000, ch);
            let mut c = PtsClock::new(rate, ch);
            let mut unfolded: u128 = 0;
            for _ in 0..5_000 {
                c.advance(n);
                unfolded += n as u128;
                // The clock must always equal the duration of every sample ever charged to it,
                // computed in one shot from zero — the property the fold could silently break.
                assert!(
                    c.samples < c.samples_per_sec,
                    "{rate}/{ch}ch: the total was not folded"
                );
                assert_eq!(
                    c.pts_ns(),
                    (unfolded * 1_000_000_000 / (rate as u128 * ch as u128)) as u64,
                    "{rate} Hz/{ch}ch after {unfolded} samples"
                );
            }
        }
    }

    /// The re-anchor is forward-only, and it restarts the running total rather than adding to it.
    /// Both halves matter: moving back would re-issue a pts the client has already played, and
    /// keeping the count across a re-anchor would charge the same span twice.
    #[test]
    fn the_reanchor_only_ever_moves_the_clock_forward() {
        let (rate, ch) = (44_100u32, 2u8);
        let n = pcm::samples_per_frame(rate, 5_000, ch);
        let mut c = PtsClock::new(rate, ch);
        c.reanchor(1_000_000_000);
        assert_eq!(c.pts_ns(), 1_000_000_000);
        c.advance(n);
        let after = c.pts_ns();
        assert_eq!(after, 1_000_000_000 + 4_988_662);
        // An anchor behind the wire clock — capture returning after infilled frames advanced it —
        // is ignored outright.
        c.reanchor(1_000_000_000);
        assert_eq!(c.pts_ns(), after, "a late anchor must not rewind the wire");
        c.reanchor(after);
        assert_eq!(c.pts_ns(), after, "an equal anchor is not a step either");
        // Forward is taken, and the total restarts from it rather than compounding.
        c.reanchor(after + 1_000_000);
        assert_eq!(c.pts_ns(), after + 1_000_000);
        c.advance(n);
        assert_eq!(c.pts_ns(), after + 1_000_000 + 4_988_662);
    }
}
