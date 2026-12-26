//! The Android side of the stats overlay: a handle on the connector's shared window
//! ([`punktfunk_core::hud::Stats`]) plus what only this client knows, the decoder it resolved and
//! the presenter's cadence readout. The window does the windowing and the formatting; this
//! forwards stamps in the shapes the decode paths hold them. Pure `std` plus the core, so it
//! builds on the host workspace too.

use punktfunk_core::config::Mode;
use punktfunk_core::hud::{self, Stats, StatsSnapshot, StatsVerbosity};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What [`VideoStats::no_picture`] reads, for one stream mode: when the first stamp at it came,
/// the presentation time (µs) of the first access unit fed at it, whether a decoder handed back a
/// picture fed at it, and whether a bring-up at it found no codec that configures and starts.
/// A stamp at another mode starts the record again.
#[derive(Default)]
struct PictureWatch {
    mode: Mode,
    since: Option<Instant>,
    first_pts_us: Option<u64>,
    decoded: bool,
    refused: bool,
}

impl PictureWatch {
    /// The record for `mode`, started again when the stream has moved to another mode.
    fn at(&mut self, mode: Mode) -> &mut PictureWatch {
        if self.since.is_none() || self.mode != mode {
            *self = PictureWatch {
                mode,
                since: Some(Instant::now()),
                ..Default::default()
            };
        }
        self
    }
}

/// [`VideoStats::no_picture`]: the stream's mode has shown a picture, or it is too soon to say.
pub const PICTURE_SHOWN: i32 = 0;
/// [`VideoStats::no_picture`]: frames have arrived at this mode for the wait, and none decoded.
pub const PICTURE_NONE_DECODED: i32 = 1;
/// [`VideoStats::no_picture`]: a bring-up at this mode found no codec that configures and starts.
pub const PICTURE_REFUSED: i32 = 2;

pub struct VideoStats {
    hud: Arc<Stats>,
    /// The codec's resolved `AMediaCodec` name, and whether it advertised `FEATURE_LowLatency`.
    decoder: Mutex<Option<(String, bool)>>,
    /// The presenter's last 1 s cadence window: off-mode present intervals (‰) and frames the
    /// compositor coalesced onto one vsync. Gauges; the presenter owns the window.
    judder_permille: AtomicU32,
    coalesced: AtomicU64,
    /// The last window as numbers (`nativeVideoStatsSample`), kept beside the lines each
    /// `nativeVideoStatsLines` call formats, so the two views read one window. Empty until then.
    sample: Mutex<Vec<f32>>,
    /// The window `sample` was read from, for [`VideoStats::panel`]. `None` until the first.
    window: Mutex<Option<StatsSnapshot>>,
    /// When the decode thread entered a codec call that has not returned; `None` between calls.
    codec_call: Mutex<Option<Instant>>,
    /// For [`VideoStats::no_picture`]: the MediaCodec lane's record at the stream's current mode.
    picture: Mutex<PictureWatch>,
}

/// A realtime stamp as the core takes it. A stamp that never happened reads 0.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
fn ns(v: i128) -> u64 {
    v.clamp(0, i128::from(u64::MAX)) as u64
}

/// The ceiling on any latency sample. A vendor's first render callbacks can carry a garbage
/// stamp, and one such sample would poison every max and percentile it lands in.
pub const SANE_NS: i128 = 10_000_000_000;

/// A span of `v` ns as µs when it lies in (0, [`SANE_NS`]), else `None`.
pub fn sane_us(v: i128) -> Option<u64> {
    (v > 0 && v < SANE_NS).then_some((v / 1000) as u64)
}

/// Publish one frame's glass-to-glass figure, `displayed_real_ns + offset_ns - pts_ns`, into
/// `video_e2e` and return it in µs. The audio plane steers its ring by that atomic, so every
/// presenter calls this whatever the HUD state, and an insane value is dropped rather than stored.
#[cfg_attr(not(target_os = "android"), allow(dead_code))]
pub fn publish_e2e(
    video_e2e: &AtomicU64,
    displayed_real_ns: i128,
    offset_ns: i64,
    pts_ns: u64,
) -> Option<u64> {
    let e2e_ns = displayed_real_ns + i128::from(offset_ns) - i128::from(pts_ns);
    let us = sane_us(e2e_ns)?;
    video_e2e.store(e2e_ns as u64, Ordering::Relaxed);
    Some(us)
}

impl VideoStats {
    pub fn new(hud: Arc<Stats>) -> VideoStats {
        VideoStats {
            hud,
            decoder: Mutex::new(None),
            judder_permille: AtomicU32::new(0),
            coalesced: AtomicU64::new(0),
            sample: Mutex::new(Vec::new()),
            window: Mutex::new(None),
            codec_call: Mutex::new(None),
            picture: Mutex::new(PictureWatch::default()),
        }
    }

    /// An access unit with presentation time `pts_us` reached the MediaCodec feeder while the
    /// stream ran at `mode`.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_au(&self, mode: Mode, pts_us: u64) {
        crate::session::lock_recover(&self.picture)
            .at(mode)
            .first_pts_us
            .get_or_insert(pts_us);
    }

    /// A decoder handed back the picture with presentation time `pts_us` while the stream ran at
    /// `mode`. It counts for `mode` only if it was fed at `mode`: a frame from before a switch can
    /// leave the decoder after the switch.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_output(&self, mode: Mode, pts_us: u64) {
        let mut watch = crate::session::lock_recover(&self.picture);
        let watch = watch.at(mode);
        if watch.first_pts_us.is_some_and(|first| pts_us >= first) {
            watch.decoded = true;
        }
    }

    /// A bring-up at `mode` found no codec that configures and starts.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_refused(&self, mode: Mode) {
        crate::session::lock_recover(&self.picture).at(mode).refused = true;
    }

    /// Whether the stream's current mode has shown no picture: [`PICTURE_REFUSED`] once a
    /// bring-up refused it, [`PICTURE_NONE_DECODED`] once frames have arrived at it for `after`
    /// with no output, else [`PICTURE_SHOWN`]. A PyroWave session never stamps, so it reads
    /// [`PICTURE_SHOWN`].
    pub fn no_picture(&self, after: Duration) -> i32 {
        let watch = crate::session::lock_recover(&self.picture);
        if watch.decoded {
            PICTURE_SHOWN
        } else if watch.refused {
            PICTURE_REFUSED
        } else if watch.since.is_some_and(|t| t.elapsed() >= after) {
            PICTURE_NONE_DECODED
        } else {
            PICTURE_SHOWN
        }
    }

    /// Runs `f`, a call into the device's codec service, stamped for [`VideoStats::codec_stuck`].
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn codec_call<T>(&self, f: impl FnOnce() -> T) -> T {
        *crate::session::lock_recover(&self.codec_call) = Some(Instant::now());
        let out = f();
        *crate::session::lock_recover(&self.codec_call) = None;
        out
    }

    /// Whether a codec call has run for at least `after`. A hung vendor codec service can hold the
    /// call, and every later create, until the device restarts.
    pub fn codec_stuck(&self, after: Duration) -> bool {
        crate::session::lock_recover(&self.codec_call).is_some_and(|t| t.elapsed() >= after)
    }

    pub fn keep_sample(&self, sample: Vec<f32>) {
        *crate::session::lock_recover(&self.sample) = sample;
    }

    /// The last window's numbers; empty before the first formatted window.
    pub fn sample(&self) -> Vec<f32> {
        crate::session::lock_recover(&self.sample).clone()
    }

    pub fn keep_window(&self, window: StatsSnapshot) {
        *crate::session::lock_recover(&self.window) = Some(window);
    }

    /// The last kept window as [`hud::encode_panel`] writes it, with the minute before it in its
    /// charts. `None` at Off and before the first window.
    pub fn panel(&self, tier: StatsVerbosity, advanced: bool) -> Option<String> {
        let window = crate::session::lock_recover(&self.window);
        let panel = hud::panel(window.as_ref()?, &self.hud.history(), tier, advanced)?;
        Some(hud::encode_panel(&panel))
    }

    /// The core's sample of the window that closed last. All zero before the first.
    pub fn newest(&self) -> hud::Sample {
        let history = self.hud.history();
        history.samples().last().copied().unwrap_or_default()
    }

    /// The charge of the device this app runs on. `None` = it has no battery.
    pub fn set_battery(&self, battery: Option<hud::Battery>) {
        self.hud.set_battery(battery);
    }

    /// Whether the overlay wants samples. The decode paths skip their clock reads while not.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn enabled(&self) -> bool {
        self.hud.enabled()
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_cadence(&self, judder_permille: u32, coalesced: u64) {
        self.judder_permille
            .store(judder_permille, Ordering::Relaxed);
        self.coalesced.store(coalesced, Ordering::Relaxed);
    }

    pub fn judder_permille(&self) -> u32 {
        self.judder_permille.load(Ordering::Relaxed)
    }

    pub fn coalesced(&self) -> u64 {
        self.coalesced.load(Ordering::Relaxed)
    }

    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn set_decoder(&self, name: &str, low_latency: bool) {
        *self
            .decoder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some((name.to_owned(), low_latency));
    }

    /// `c2.qti.avc.decoder · low-latency`, or `""` before the decode thread resolved one.
    pub fn decoder_label(&self) -> String {
        match &*self
            .decoder
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
        {
            Some((name, true)) => format!("{name} · low-latency"),
            Some((name, false)) => name.clone(),
            None => String::new(),
        }
    }

    /// One decoded frame: counted, stamped capture → decoded, plus its received → decoded span.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_decoded(&self, pts_ns: u64, decoded_ns: i128, decode_us: Option<u64>) {
        self.hud.note_decoded(pts_ns, ns(decoded_ns));
        if let Some(us) = decode_us {
            self.hud.note_decode_us(us, false);
        }
    }

    /// One frame's received → hand-back span: the overlay's Standard `decode`, which stops where
    /// Moonlight's does even while the decoder still writes the pixels.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_handed_back_us(&self, us: u64) {
        self.hud.note_moonlight_decode_us(us);
    }

    /// One shown frame's hand-back and present submit: Moonlight's frame queue delay, the
    /// Standard overlay's `display`.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_moonlight_queue(&self, handed_back_ns: i128, released_ns: i128) {
        self.hud
            .note_moonlight_queue(ns(handed_back_ns), ns(released_ns));
    }

    /// One frame on glass. `released_ns` is the presenter's submit (`0` = none paired): the core
    /// splits `display` into pace and latch from it, and latch is this platform's OS floor.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_displayed(
        &self,
        pts_ns: u64,
        decoded_ns: i128,
        released_ns: i128,
        displayed_ns: i128,
    ) {
        self.hud
            .note_displayed(pts_ns, ns(decoded_ns), ns(released_ns), ns(displayed_ns));
        if let Some(us) = sane_us(displayed_ns - released_ns).filter(|_| released_ns > 0) {
            self.hud.note_os_floor_us(us);
        }
    }

    /// Frames released without rendering: newest-wins pacing and held-off drops.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_skipped(&self, n: u64) {
        self.hud.note_skipped(n.min(u64::from(u32::MAX)) as u32, 0);
    }

    /// Parked AUs dropped before feeding: the decoder fell behind. Counts into `skipped` too.
    #[cfg_attr(not(target_os = "android"), allow(dead_code))]
    pub fn note_skipped_overflow(&self, n: u64) {
        self.hud.note_skipped(0, n.min(u64::from(u32::MAX)) as u32);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publish_e2e_stores_only_sane_samples() {
        let e2e = AtomicU64::new(7);
        assert_eq!(
            publish_e2e(&e2e, 5_000_000, 1_000_000, 2_000_000),
            Some(4_000)
        );
        assert_eq!(e2e.load(Ordering::Relaxed), 4_000_000);
        assert_eq!(publish_e2e(&e2e, 1_000, 0, 2_000), None);
        assert_eq!(publish_e2e(&e2e, SANE_NS, 0, 0), None);
        assert_eq!(e2e.load(Ordering::Relaxed), 4_000_000);
    }

    #[test]
    fn the_panel_is_the_kept_window() {
        let hud = Arc::new(Stats::new(Arc::default()));
        let stats = VideoStats::new(hud.clone());
        assert_eq!(stats.panel(StatsVerbosity::Normal, false), None);
        stats.set_battery(Some(hud::Battery {
            percent: 18,
            charging: false,
        }));
        stats.keep_window(hud.drain(&hud::Counters::default()));
        let panel = |tier| stats.panel(tier, false);
        assert!(panel(StatsVerbosity::Compact).is_some_and(|p| p.starts_with("chip\n")));
        let detailed = panel(StatsVerbosity::Detailed).unwrap();
        assert!(detailed.contains("\nbattery\t18\t1\n"), "{detailed}");
        // The kept window is the one point of the chart.
        assert!(detailed.contains("\nseries\treceived\t0\n"), "{detailed}");
        assert_eq!(panel(StatsVerbosity::Off), None);
    }

    #[test]
    fn codec_stuck_only_inside_a_call() {
        let stats = VideoStats::new(Arc::new(Stats::new(Arc::default())));
        assert!(!stats.codec_stuck(Duration::ZERO));
        assert!(stats.codec_call(|| stats.codec_stuck(Duration::ZERO)));
        assert!(!stats.codec_call(|| stats.codec_stuck(Duration::from_secs(60))));
        assert!(!stats.codec_stuck(Duration::ZERO));
    }

    #[test]
    fn no_picture_holds_per_mode_until_an_output() {
        let stats = VideoStats::new(Arc::new(Stats::new(Arc::default())));
        let fhd = Mode {
            width: 1920,
            height: 1080,
            refresh_hz: 60,
            refresh_mhz: 0,
        };
        let wide = Mode { width: 2400, ..fhd };
        let long = Duration::from_secs(60);
        // Nothing arrived yet: no verdict.
        assert_eq!(stats.no_picture(Duration::ZERO), PICTURE_SHOWN);
        stats.note_au(fhd, 1_000);
        assert_eq!(stats.no_picture(Duration::ZERO), PICTURE_NONE_DECODED);
        assert_eq!(stats.no_picture(long), PICTURE_SHOWN);
        stats.note_output(fhd, 1_000);
        assert_eq!(stats.no_picture(Duration::ZERO), PICTURE_SHOWN);
        // After a switch, a picture fed before it does not count for the new mode.
        stats.note_au(wide, 3_000);
        stats.note_output(wide, 2_000);
        assert_eq!(stats.no_picture(Duration::ZERO), PICTURE_NONE_DECODED);
        // A bring-up refused at the new mode is said at once.
        stats.note_refused(wide);
        assert_eq!(stats.no_picture(long), PICTURE_REFUSED);
        // Back at a mode that decodes, the first picture fed there clears it.
        stats.note_au(fhd, 5_000);
        assert_eq!(stats.no_picture(long), PICTURE_SHOWN);
        stats.note_output(fhd, 5_000);
        assert_eq!(stats.no_picture(Duration::ZERO), PICTURE_SHOWN);
    }
}
