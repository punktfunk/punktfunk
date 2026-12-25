//! DualSense pad audio (`0xD1`) over Bluetooth, the platform-free half. A Bluetooth pad has no
//! audio device: its speaker and voice coils play from HID output report `0x36`, one per 512
//! source frames. Each report carries an output-state block, 32 stereo coil frames as signed
//! 8-bit at 3 kHz, and one 10 ms Opus frame for the speaker. [`BtFramer`] turns the host's
//! packets into reports on their clock; each client writes them.

use super::jitter::{crossfade_drop, JitterPolicy, JitterTuning};
use super::pad_mix::{PadDecode, QuadMixer, MAX_FRAME_SAMPLES, PAD_CHANNELS};
use super::SAMPLE_RATE_HZ;
use crate::quic::PadAudioFrame;
use std::collections::VecDeque;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// 48 kHz source frames per report: the pad's media clock.
pub const BT_BLOCK_FRAMES: usize = 512;
/// One report per block, 512 / 48 kHz.
pub const BT_REPORT_PERIOD: Duration = Duration::from_nanos(10_666_667);
/// The pad plays one 480-frame Opus frame per block, so the speaker pair is resampled 16:15.
pub const BT_SPEAKER_FRAMES: usize = 480;
/// 160 kbit/s CBR at 10 ms.
pub const BT_OPUS_BITRATE: i32 = 160_000;
pub const BT_OPUS_BYTES: usize = 200;
pub const MEDIA_REPORT_LEN: usize = 398;
/// Depth of the [`BtFramer`]'s ring. A read takes 10.7 ms and a speaker frame brings 10, so 30 ms
/// leaves a frame's slack; the policy deepens it on a link that needs more.
const TUNING: JitterTuning = JitterTuning {
    base_target_ms: 30,
    ..JitterTuning::AAUDIO
};

const MEDIA_REPORT_ID: u8 = 0x36;
const STATE_LEN: usize = 63;
/// 32 stereo frames at 3 kHz.
const COIL_BYTES: usize = 64;
const DECIMATE: usize = 16;
const TAPS: usize = 96;
/// The −6 dB point, under the 1.5 kHz output Nyquist; the stopband starts near 2 kHz.
const CUTOFF_HZ: f32 = 1_200.0;

/// The report's output-state block. Every report selects the coil source: audio haptics, or
/// the motor levels in `rumble` (`left`, `right`), so a report without the levels the pad is
/// playing would stop that rumble. No other field is marked valid; lights, triggers and volumes keep
/// what the pad was last told.
pub fn media_state(rumble: Option<(u8, u8)>) -> [u8; STATE_LEN] {
    let mut s = [0u8; STATE_LEN];
    if let Some((left, right)) = rumble {
        s[0] = 0x02; // the motor levels drive the coils
        s[2] = right;
        s[3] = left;
        s[38] = 0x04; // improved rumble emulation, as SDL selects over Bluetooth
    }
    s
}

/// Low-pass and ÷16 for the coil pair: four-channel 48 kHz float in, signed 8-bit at 3 kHz out.
pub struct HapticsDecimator {
    taps: [f32; TAPS],
    /// The last `TAPS - 1` coil frames, then the block being filtered.
    hist: Vec<[f32; 2]>,
}

impl Default for HapticsDecimator {
    fn default() -> Self {
        // Hann-windowed sinc, normalised to unity DC gain.
        let fc = CUTOFF_HZ / SAMPLE_RATE_HZ as f32;
        let mid = (TAPS - 1) as f32 / 2.0;
        let mut taps = [0f32; TAPS];
        for (i, t) in taps.iter_mut().enumerate() {
            let x = i as f32 - mid;
            let sinc = (2.0 * PI * fc * x).sin() / (PI * x);
            *t = sinc * (0.5 - 0.5 * (2.0 * PI * i as f32 / (TAPS - 1) as f32).cos());
        }
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        HapticsDecimator {
            taps,
            hist: vec![[0.0; 2]; TAPS - 1],
        }
    }
}

impl HapticsDecimator {
    /// The coils of one block (`BT_BLOCK_FRAMES` four-channel frames), as interleaved L/R bytes.
    pub fn block(&mut self, quad: &[f32]) -> [u8; COIL_BYTES] {
        debug_assert_eq!(quad.len(), BT_BLOCK_FRAMES * PAD_CHANNELS);
        self.hist
            .extend(quad.chunks_exact(PAD_CHANNELS).map(|f| [f[2], f[3]]));
        let mut out = [0u8; COIL_BYTES];
        for (k, pair) in out.chunks_exact_mut(2).enumerate() {
            // Output k lands on the last frame of its group; the taps are symmetric.
            let start = k * DECIMATE + DECIMATE - 1;
            let (mut l, mut r) = (0f32, 0f32);
            for (h, x) in self.taps.iter().zip(&self.hist[start..start + TAPS]) {
                l += h * x[0];
                r += h * x[1];
            }
            pair[0] = to_s8(l);
            pair[1] = to_s8(r);
        }
        self.hist.drain(..self.hist.len() - (TAPS - 1));
        out
    }
}

fn to_s8(x: f32) -> u8 {
    (x * 127.0).round().clamp(-128.0, 127.0) as i8 as u8
}

/// The speaker pair of one block, resampled 16:15 to the frames the pad plays per report.
pub fn speaker_block(quad: &[f32], out: &mut [f32; BT_SPEAKER_FRAMES * 2]) {
    debug_assert_eq!(quad.len(), BT_BLOCK_FRAMES * PAD_CHANNELS);
    for (j, o) in out.chunks_exact_mut(2).enumerate() {
        let pos = j * BT_BLOCK_FRAMES;
        let i = pos / BT_SPEAKER_FRAMES;
        let frac = (pos % BT_SPEAKER_FRAMES) as f32 / BT_SPEAKER_FRAMES as f32;
        let (a, b) = (&quad[i * PAD_CHANNELS..], &quad[(i + 1) * PAD_CHANNELS..]);
        o[0] = a[0] + (b[0] - a[0]) * frac;
        o[1] = a[1] + (b[1] - a[1]) * frac;
    }
}

/// Report `0x36`, with its sequence nibble and report counter.
#[derive(Default)]
pub struct MediaReport {
    seq: u8,
    counter: u8,
}

impl MediaReport {
    pub fn pack(
        &mut self,
        state: &[u8; STATE_LEN],
        coils: &[u8; COIL_BYTES],
        opus: &[u8; BT_OPUS_BYTES],
    ) -> [u8; MEDIA_REPORT_LEN] {
        let mut r = [0u8; MEDIA_REPORT_LEN];
        r[0] = MEDIA_REPORT_ID;
        r[1] = self.seq << 4;
        self.seq = (self.seq + 1) & 0x0F;
        let header = [0xFE, 0x60, 0x60, 0x60, 0x60, 0x60, self.counter];
        self.counter = self.counter.wrapping_add(1);
        // Sub-packets: id with the sized bit, length, body. The pad reads them at these offsets.
        let mut at = 2;
        for (id, body) in [
            (0x11, &header[..]),
            (0x10, &state[..]),
            (0x12, &coils[..]),
            (0x13, &opus[..]),
        ] {
            r[at] = 0x80 | id;
            r[at + 1] = body.len() as u8;
            r[at + 2..at + 2 + body.len()].copy_from_slice(body);
            at += 2 + body.len();
        }
        let crc = bt_crc(&r[..MEDIA_REPORT_LEN - 4]);
        r[MEDIA_REPORT_LEN - 4..].copy_from_slice(&crc.to_le_bytes());
        r
    }
}

/// Blocks of sound in, one report each out, under one report count.
pub struct BtEncoder {
    coils: HapticsDecimator,
    packer: MediaReport,
    enc: opus::Encoder,
}

impl BtEncoder {
    pub fn new() -> opus::Result<BtEncoder> {
        let mut enc = opus::Encoder::new(
            SAMPLE_RATE_HZ,
            opus::Channels::Stereo,
            opus::Application::Audio,
        )?;
        enc.set_bitrate(opus::Bitrate::Bits(BT_OPUS_BITRATE))?;
        enc.set_vbr(false)?;
        enc.set_complexity(0)?;
        Ok(BtEncoder {
            coils: HapticsDecimator::default(),
            packer: MediaReport::default(),
            enc,
        })
    }

    /// The report that plays `quad`, `BT_BLOCK_FRAMES` four-channel frames, and carries `rumble`
    /// as [`media_state`] does.
    pub fn report(
        &mut self,
        quad: &[f32],
        rumble: Option<(u8, u8)>,
    ) -> opus::Result<[u8; MEDIA_REPORT_LEN]> {
        let mut speaker = [0f32; BT_SPEAKER_FRAMES * 2];
        speaker_block(quad, &mut speaker);
        let mut opus = [0u8; BT_OPUS_BYTES];
        self.enc.encode_float(&speaker, &mut opus)?;
        let coils = self.coils.block(quad);
        Ok(self.packer.pack(&media_state(rumble), &coils, &opus))
    }
}

/// The pad's packets in, one report per [`BT_REPORT_PERIOD`] out, through the same
/// [`JitterPolicy`] and concealment the main audio plays through. The host stops sending once a
/// sound has ended, so a ring that runs dry on silence rests; one that runs dry on sound is the
/// link's doing, which concealment bridges and the policy answers with a deeper ring.
pub struct BtFramer {
    stage: PadDecode,
    mixer: QuadMixer<f32>,
    pcm: Vec<f32>,
    pad: u8,
    mixed: Vec<f32>,
    ring: VecDeque<f32>,
    policy: JitterPolicy,
    /// `policy` as the last packet found it. What the ring learns while it drains after that is
    /// void once the sound turns out to be over.
    at_packet: JitterPolicy,
    due: Option<Instant>,
    out: BtEncoder,
    block: Vec<f32>,
}

impl BtFramer {
    /// `haptics` and `speaker` are the player's settings, as [`PadDecode::new`] takes them.
    pub fn new(haptics: bool, speaker: bool) -> opus::Result<BtFramer> {
        let policy = JitterPolicy::new_at_rate(TUNING, PAD_CHANNELS as u8, SAMPLE_RATE_HZ);
        Ok(BtFramer {
            stage: PadDecode::new(haptics, speaker),
            // The policy trims the ring; this cap only bounds what one stall can deliver at once.
            mixer: QuadMixer::new((TUNING.hard_cap_ms * SAMPLE_RATE_HZ / 1000) as usize),
            pcm: vec![0.0; MAX_FRAME_SAMPLES * 2],
            pad: 0,
            mixed: Vec::new(),
            ring: VecDeque::new(),
            at_packet: policy.clone(),
            policy,
            due: None,
            out: BtEncoder::new()?,
            block: vec![0.0; BT_BLOCK_FRAMES * PAD_CHANNELS],
        })
    }

    /// Take one packet. Returns its decoded stereo, as [`PadDecode::decode_frame`] does.
    pub fn push(&mut self, frame: &PadAudioFrame, now: Instant) -> Option<&[f32]> {
        self.pad = frame.pad;
        self.at_packet = self.policy.clone();
        let n = self
            .stage
            .decode_frame(frame, &mut self.pcm, &mut self.mixer, now)?;
        Some(&self.pcm[..n * 2])
    }

    /// The depth the link has needed so far, and the audio synthesised to bridge it.
    pub fn depth_and_concealed_ms(&self) -> (u32, u64) {
        (self.policy.target_ms(), self.stage.concealed_ms())
    }

    /// When the next report is due; `None` while the ring fills.
    pub fn due(&self) -> Option<Instant> {
        self.due
    }

    /// The report due by `now`, carrying `rumble` as [`media_state`] does. A caller a whole
    /// period late restarts the clock at `now` instead of bursting.
    pub fn poll(
        &mut self,
        now: Instant,
        rumble: Option<(u8, u8)>,
    ) -> opus::Result<Option<[u8; MEDIA_REPORT_LEN]>> {
        let at = match self.due {
            Some(t) if now < t => return Ok(None),
            Some(t) if now <= t + BT_REPORT_PERIOD => t,
            _ => now,
        };
        let queued = self.ring.len() / PAD_CHANNELS;
        self.stage
            .conceal(self.pad, queued, &mut self.pcm, &mut self.mixer, now);
        if self.stage.take_late() {
            self.policy.note_late_packets();
        }
        self.mixed.clear();
        self.mixer.pop(&mut self.mixed, now);
        self.ring.extend(self.mixed.iter());
        let want = self.block.len();
        let step = self.policy.step(self.ring.len(), want);
        if step.drop_front > 0 {
            crossfade_drop(&mut self.ring, step.drop_front, step.crossfade);
        }
        if step.silence {
            self.due = None;
            return Ok(None);
        }
        let n = self.ring.len().min(want);
        for (d, s) in self.block.iter_mut().zip(self.ring.drain(..n)) {
            *d = s;
        }
        self.block[n..].fill(0.0);
        self.due = Some(at + BT_REPORT_PERIOD);
        if self.stage.sounding() {
            self.policy.note_read(n < want);
        } else if n < want {
            self.policy = self.at_packet.clone();
            self.policy.rest();
            self.due = None;
        }

        self.out.report(&self.block, rumble).map(Some)
    }
}

/// The rumble each wire pad plays: `deadline_ms << 16 | left << 8 | right`. A media report
/// re-selects the coil source, so it carries these levels rather than stop them.
static RUMBLE: [AtomicU64; crate::input::MAX_PADS] =
    [const { AtomicU64::new(0) }; crate::input::MAX_PADS];

/// Mirror a rumble on `pad`: the levels its report carries (`>> 8`) until `ms` runs out.
pub fn note_rumble(pad: u8, low: u16, high: u16, ms: u32) {
    if let Some(slot) = RUMBLE.get(usize::from(pad)) {
        let until = rumble_clock() + u64::from(ms);
        let levels = u64::from(low >> 8) << 8 | u64::from(high >> 8);
        slot.store(until << 16 | levels, Ordering::Relaxed);
    }
}

/// `(left, right)` while a mirrored rumble still runs.
pub fn rumble_now(pad: u8) -> Option<(u8, u8)> {
    let v = RUMBLE.get(usize::from(pad))?.load(Ordering::Relaxed);
    let (left, right) = ((v >> 8) as u8, v as u8);
    (rumble_clock() < v >> 16 && (left, right) != (0, 0)).then_some((left, right))
}

fn rumble_clock() -> u64 {
    static EPOCH: OnceLock<Instant> = OnceLock::new();
    EPOCH.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// A Bluetooth output report ends in a little-endian CRC-32 over the HID transaction header
/// `0xA2` and the report.
pub fn bt_crc(report: &[u8]) -> u32 {
    let mut h = crc32fast::Hasher::new();
    h.update(&[0xA2]);
    h.update(report);
    h.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio::pad_mix::peak;
    use crate::quic::{PAD_AUDIO_KIND_HAPTICS, PAD_AUDIO_KIND_SPEAKER};

    fn quad(f: impl Fn(usize) -> [f32; 4]) -> Vec<f32> {
        (0..BT_BLOCK_FRAMES).flat_map(f).collect()
    }

    #[test]
    fn crc_seeds_with_the_transaction_header() {
        assert_eq!(bt_crc(&[]), 0xEADA_2D49);
    }

    #[test]
    fn media_report_layout() {
        let mut m = MediaReport::default();
        let state = media_state(None);
        let r = m.pack(&state, &[7; COIL_BYTES], &[9; BT_OPUS_BYTES]);
        assert_eq!(r[..4], [0x36, 0x00, 0x91, 7]);
        assert_eq!(r[10], 0, "first report counter");
        assert_eq!(r[11..13], [0x90, 63]);
        assert_eq!(r[76..78], [0x92, 64]);
        assert!(r[78..142].iter().all(|&b| b == 7));
        assert_eq!(r[142..144], [0x93, 200]);
        assert!(r[144..344].iter().all(|&b| b == 9));
        assert!(r[344..394].iter().all(|&b| b == 0));
        assert_eq!(r[394..], bt_crc(&r[..394]).to_le_bytes());
        for n in 1..=16u8 {
            let r = m.pack(&state, &[0; COIL_BYTES], &[0; BT_OPUS_BYTES]);
            assert_eq!(r[1], (n & 0x0F) << 4, "sequence nibble wraps");
            assert_eq!(r[10], n, "report counter");
        }
    }

    #[test]
    fn state_names_rumble_or_selects_audio_haptics() {
        assert_eq!(media_state(None), [0; STATE_LEN]);
        let s = media_state(Some((0x40, 0x80)));
        assert_eq!((s[0], s[2], s[3], s[38]), (0x02, 0x80, 0x40, 0x04));
        assert_eq!(s.iter().filter(|&&b| b != 0).count(), 4);
    }

    #[test]
    fn coils_pass_low_frequencies_and_reject_aliases() {
        let peak = |hz: f32| {
            let mut d = HapticsDecimator::default();
            let mut max = 0i8;
            for b in 0..8 {
                let block = quad(|n| {
                    let t = (b * BT_BLOCK_FRAMES + n) as f32 / SAMPLE_RATE_HZ as f32;
                    let s = (2.0 * PI * hz * t).sin();
                    [0.0, 0.0, s, -s]
                });
                let out = d.block(&block);
                if b > 0 {
                    max = out
                        .iter()
                        .map(|&x| (x as i8).saturating_abs())
                        .fold(max, i8::max);
                }
            }
            max
        };
        assert!(peak(150.0) >= 125, "150 Hz plays at full scale");
        assert!(peak(2_800.0) <= 2, "2.8 kHz would alias to 200 Hz");
    }

    #[test]
    fn coils_interleave_left_right_and_clip() {
        let mut d = HapticsDecimator::default();
        let block = quad(|_| [0.0, 0.0, 2.0, -0.25]);
        d.block(&block);
        let out = d.block(&block);
        for pair in out.chunks_exact(2) {
            assert_eq!(pair[0] as i8, 127);
            assert_eq!(pair[1] as i8, -32);
        }
    }

    #[test]
    fn speaker_resamples_sixteen_to_fifteen() {
        let block = quad(|n| [n as f32, 0.25, 0.0, 0.0]);
        let mut out = [0f32; BT_SPEAKER_FRAMES * 2];
        speaker_block(&block, &mut out);
        for (j, f) in out.chunks_exact(2).enumerate() {
            assert!((f[0] - j as f32 * 16.0 / 15.0).abs() < 1e-3);
            assert_eq!(f[1], 0.25);
        }
    }

    /// A host stream of one kind: `level` on both channels, one packet per call.
    struct Source {
        enc: opus::Encoder,
        kind: u8,
        frames: usize,
        seq: u32,
        pts_ns: u64,
        phase: f32,
    }

    impl Source {
        fn new(kind: u8, frames: usize) -> Source {
            let (rate, ch) = (SAMPLE_RATE_HZ, opus::Channels::Stereo);
            Source {
                enc: opus::Encoder::new(rate, ch, opus::Application::Audio).unwrap(),
                kind,
                frames,
                seq: 0,
                pts_ns: 0,
                phase: 0.0,
            }
        }

        fn packet(&mut self, level: f32) -> PadAudioFrame {
            let mut pcm = vec![0f32; self.frames * 2];
            for fr in pcm.chunks_mut(2) {
                self.phase += 2.0 * PI * 440.0 / SAMPLE_RATE_HZ as f32;
                fr.fill(self.phase.sin() * level);
            }
            self.seq += 1;
            self.pts_ns += self.frames as u64 * 1_000_000_000 / u64::from(SAMPLE_RATE_HZ);
            PadAudioFrame {
                pad: 0,
                kind: self.kind,
                seq: self.seq,
                pts_ns: self.pts_ns,
                opus: self.enc.encode_vec_float(&pcm, 400).unwrap(),
            }
        }
    }

    #[test]
    fn framer_primes_keeps_its_clock_and_rests_after_a_sound() {
        let t0 = Instant::now();
        let mut f = BtFramer::new(true, true).unwrap();
        let mut src = Source::new(PAD_AUDIO_KIND_SPEAKER, 480);
        for _ in 0..3 {
            assert!(f.poll(t0, None).unwrap().is_none(), "still filling");
            f.push(&src.packet(0.5), t0);
        }
        let first = f.poll(t0, None).unwrap().expect("primed");
        assert_eq!(first[0], MEDIA_REPORT_ID);
        assert_eq!(f.due(), Some(t0 + BT_REPORT_PERIOD));
        assert!(f.poll(t0, None).unwrap().is_none(), "not due yet");

        // Slightly late keeps the grid; a whole period late restarts it.
        f.push(&src.packet(0.0), t0);
        let late = t0 + BT_REPORT_PERIOD + Duration::from_millis(3);
        let second = f.poll(late, Some((1, 2))).unwrap().expect("due");
        assert_eq!((second[10], second[13]), (1, 0x02), "counter, rumble flag");
        assert_eq!(f.due(), Some(t0 + BT_REPORT_PERIOD * 2));
        for _ in 0..4 {
            f.push(&src.packet(0.0), late);
        }
        let stalled = t0 + BT_REPORT_PERIOD * 9;
        assert!(f.poll(stalled, None).unwrap().is_some());
        assert_eq!(f.due(), Some(stalled + BT_REPORT_PERIOD));

        // The silent tail, then nothing: the sound is over and the next one fills afresh.
        while let Some(due) = f.due() {
            f.poll(due, None).unwrap();
        }
        let next = stalled + Duration::from_secs(1);
        f.push(&src.packet(0.5), next);
        assert!(f.poll(next, None).unwrap().is_none());
        let base = TUNING.base_target_ms;
        assert_eq!(
            f.depth_and_concealed_ms(),
            (base, 0),
            "an ended sound is no bad link"
        );
    }

    /// Both kinds over a link that holds everything back for 70 ms, once a second:
    /// no report goes missing and none carries a hole.
    #[test]
    fn framer_plays_through_a_link_that_stalls() {
        let t0 = Instant::now();
        let mut f = BtFramer::new(true, true).unwrap();
        let mut spk = Source::new(PAD_AUDIO_KIND_SPEAKER, 480);
        let mut hap = Source::new(PAD_AUDIO_KIND_HAPTICS, 240);
        let (mut held, mut reports) = (Vec::new(), 0u32);
        for ms in 0..8_000u64 {
            let now = t0 + Duration::from_millis(ms);
            if ms % 10 == 0 {
                held.push(spk.packet(0.3));
            }
            if ms % 5 == 0 {
                held.push(hap.packet(0.3));
            }
            if ms < 500 || ms % 1000 >= 70 {
                for p in held.drain(..) {
                    f.push(&p, now);
                }
            }
            if f.poll(now, None).unwrap().is_some() {
                reports += 1;
                if reports == 1 {
                    continue; // opens on the codec's own delay
                }
                let silent = f.block.chunks(48 * PAD_CHANNELS).filter(|c| peak(c) < 0.01);
                assert_eq!(silent.count(), 0, "a millisecond of silence at {ms} ms");
            }
        }
        assert!(reports >= 745, "{reports} of 750 reports");
        assert!(
            f.depth_and_concealed_ms().0 > TUNING.base_target_ms,
            "it learns"
        );
    }

    /// A game that closes its stream mid-sound sends no silent tail. The concealed tail is no
    /// evidence against the link, so a minute of such sounds leaves the depth alone.
    #[test]
    fn a_sound_cut_off_does_not_deepen_the_ring() {
        let t0 = Instant::now();
        let mut f = BtFramer::new(true, true).unwrap();
        let mut src = Source::new(PAD_AUDIO_KIND_HAPTICS, 240);
        for ms in 0..60_000u64 {
            let now = t0 + Duration::from_millis(ms);
            if ms % 1000 < 300 && ms % 5 == 0 {
                f.push(&src.packet(0.5), now);
            } else if ms % 1000 == 999 {
                src.pts_ns += 700_000_000;
            }
            f.poll(now, None).unwrap();
        }
        assert_eq!(f.depth_and_concealed_ms().0, TUNING.base_target_ms);
    }

    #[test]
    fn rumble_mirror_runs_until_its_duration() {
        note_rumble(3, 0x4000, 0x8000, 60_000);
        assert_eq!(rumble_now(3), Some((0x40, 0x80)));
        note_rumble(3, 0x4000, 0x8000, 0);
        assert_eq!(rumble_now(3), None, "expired");
        note_rumble(3, 0, 0, 60_000);
        assert_eq!(rumble_now(3), None, "zero levels are no rumble");
        assert_eq!(rumble_now(200), None, "out of range");
    }
}
