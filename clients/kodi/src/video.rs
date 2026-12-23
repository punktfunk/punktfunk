//! The decode lane: access units into the kernel's decoder, its pictures onto the video plane.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use pf_amcodec::{Config, Decoder, Rect};
use pf_console_app::core::caps::VideoCaps;
use pf_console_app::core::media::{FeedFlags, VideoSink, VideoSinkCaps};
use pf_console_app::platform::{Fit, StreamSpec, VideoDecoders, VideoE2e};
use punktfunk_core::hud::Stats;
use punktfunk_core::quic::Codec;
use punktfunk_core::reanchor::DecoderClass;

pub fn realtime_ns() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos() as u64)
}

/// The video plane as the decoder and the display share it: the decoder puts pictures on it,
/// the display places it and says when each picture was seen.
pub struct Plane {
    output: (u32, u32),
    state: Mutex<State>,
    arrived: Condvar,
}

#[derive(Default)]
struct State {
    /// The open stream's picture size.
    picture: Option<(u32, u32)>,
    fit: Fit,
    /// Pictures the plane was given since the display last took them, oldest first.
    given: Vec<Picture>,
    figures: Option<(Arc<Stats>, VideoE2e)>,
}

#[derive(Clone, Copy, Debug)]
pub struct Picture {
    /// The host's capture time, its own clock.
    pub host_pts_ns: u64,
    /// When the decoder handed it over, this box's realtime clock.
    pub decoded_ns: u64,
}

impl Plane {
    pub fn new(output: (u32, u32)) -> Self {
        Self {
            output,
            state: Mutex::default(),
            arrived: Condvar::new(),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set_fit(&self, fit: Fit) {
        let mut state = self.state();
        state.fit = fit;
        if let Some(picture) = state.picture {
            if let Err(e) = pf_amcodec::place(place(picture, self.output, fit)) {
                tracing::warn!(error = %e, "video plane not placed");
            }
        }
    }

    /// Whether the plane was given a picture the display has not taken, after at most `timeout`.
    pub fn wait(&self, timeout: Duration) -> bool {
        let state = self.state();
        let (state, _) = self
            .arrived
            .wait_timeout_while(state, timeout, |s| s.given.is_empty())
            .unwrap_or_else(PoisonError::into_inner);
        !state.given.is_empty()
    }

    /// The pictures given since the last call, oldest first. The plane shows the newest at the
    /// next refresh.
    pub fn take(&self) -> Vec<Picture> {
        std::mem::take(&mut self.state().given)
    }

    /// The refresh at `displayed_ns` was the first with `picture` on it.
    pub fn shown(&self, picture: Picture, displayed_ns: u64) {
        let state = self.state();
        let Some((stats, e2e)) = &state.figures else {
            return;
        };
        stats.note_displayed(
            picture.host_pts_ns,
            picture.decoded_ns,
            picture.decoded_ns,
            displayed_ns,
        );
        e2e.note(picture.host_pts_ns, displayed_ns);
    }

    fn give(&self, picture: Picture) {
        self.state().given.push(picture);
        self.arrived.notify_one();
    }
}

/// Where a picture of `picture` size sits on an `output` this size. Edges past the output are
/// cropped by the plane.
fn place(picture: (u32, u32), output: (u32, u32), fit: Fit) -> Rect {
    let (pw, ph) = (f64::from(picture.0.max(1)), f64::from(picture.1.max(1)));
    let (ow, oh) = (f64::from(output.0), f64::from(output.1));
    let (sx, sy) = (ow / pw, oh / ph);
    let (sx, sy) = match fit {
        Fit::Contain => (sx.min(sy), sx.min(sy)),
        Fit::Cover => (sx.max(sy), sx.max(sy)),
        Fit::Stretch => (sx, sy),
    };
    let (width, height) = ((pw * sx).round(), (ph * sy).round());
    Rect {
        x: ((ow - width) / 2.0).round() as i32,
        y: ((oh - height) / 2.0).round() as i32,
        width: width as i32,
        height: height as i32,
    }
}

pub struct AmlVideo {
    plane: Arc<Plane>,
}

impl AmlVideo {
    pub fn new(plane: Arc<Plane>) -> Self {
        Self { plane }
    }
}

impl VideoDecoders for AmlVideo {
    fn caps(&self) -> VideoCaps {
        let soc = pf_amcodec::caps();
        VideoCaps {
            h264: soc.h264.is_some(),
            hevc: soc.hevc.is_some(),
            max_channels: 8,
            ..VideoCaps::SWITCH
        }
    }

    fn open(&self, spec: &StreamSpec) -> Result<Box<dyn VideoSink>> {
        let picture = (spec.width, spec.height);
        let fit = {
            let mut state = self.plane.state();
            state.picture = Some(picture);
            state.given.clear();
            state.figures = Some((spec.hud.clone(), spec.video_e2e.clone()));
            state.fit
        };
        let sent = Arc::new(Sent::default());
        let (plane, decoded) = (self.plane.clone(), sent.clone());
        let decoder = Decoder::open(
            Config {
                codec: spec.codec,
                width: spec.width,
                height: spec.height,
                fps: spec.refresh_hz,
            },
            place(picture, self.plane.output, fit),
            move |pts_us| {
                if let Some(host_pts_ns) = decoded.take(pts_us) {
                    plane.give(Picture {
                        host_pts_ns,
                        decoded_ns: realtime_ns(),
                    });
                }
            },
        )
        .context("open the hardware decoder")?;
        Ok(Box::new(AmlSink {
            decoder: Mutex::new(decoder),
            plane: self.plane.clone(),
            sent,
            dead: AtomicBool::new(false),
        }))
    }

    fn lane_name(&self, _codec: Codec) -> &'static str {
        "Amlogic"
    }
}

/// The pictures inside the decoder: the timestamp each was fed under and the host's own.
#[derive(Default)]
struct Sent(Mutex<VecDeque<(u64, u64)>>);

impl Sent {
    fn queue(&self) -> std::sync::MutexGuard<'_, VecDeque<(u64, u64)>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Notes a picture about to be fed, and names the timestamp it goes in under: microseconds,
    /// never the `0` the decoder reads as none.
    fn note(&self, host_pts_ns: u64) -> u64 {
        let pts_us = (host_pts_ns / 1000).max(1);
        self.queue().push_back((pts_us, host_pts_ns));
        pts_us
    }

    /// The host's timestamp of the picture that came out as `pts_us`. Those fed before it will
    /// not come: the stream has no reordering, and a damaged picture is dropped.
    fn take(&self, pts_us: u64) -> Option<u64> {
        let mut queue = self.queue();
        let at = queue.iter().position(|(us, _)| *us == pts_us)?;
        queue.drain(..=at).next_back().map(|(_, ns)| ns)
    }
}

struct AmlSink {
    decoder: Mutex<Decoder>,
    plane: Arc<Plane>,
    sent: Arc<Sent>,
    dead: AtomicBool,
}

impl VideoSink for AmlSink {
    fn name(&self) -> &'static str {
        "Amlogic"
    }

    fn caps(&self) -> VideoSinkCaps {
        VideoSinkCaps {
            // An anchor brings the picture back. A refresh wave does not, and its HEVC pictures
            // come in several slices, which the decoder never gets.
            decoder_class: DecoderClass::Strict,
            ..VideoSinkCaps::FEED_ONLY
        }
    }

    fn feed(&self, au: &[u8], _pts_ns: u64, flags: FeedFlags) -> Result<()> {
        let mut decoder = self.decoder.lock().unwrap_or_else(PoisonError::into_inner);
        let pts_us = self.sent.note(flags.host_pts_ns);
        let fed = decoder.feed(au, pts_us);
        if fed.is_err() {
            // The port holds half a picture now, or takes nothing more.
            self.sent.queue().clear();
            if let Err(e) = decoder.reset() {
                tracing::error!(error = %e, "hardware decoder did not start over");
                self.dead.store(true, Ordering::Relaxed);
            }
        }
        fed.context("feed the hardware decoder")
    }

    fn queue_depth(&self) -> Option<u32> {
        Some(self.sent.queue().len() as u32)
    }

    fn keyframe_due(&self) -> bool {
        self.decoder
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keyframe_due()
    }

    fn is_dead(&self) -> bool {
        self.dead.load(Ordering::Relaxed)
    }
}

impl Drop for AmlSink {
    fn drop(&mut self) {
        let mut state = self.plane.state();
        state.picture = None;
        state.figures = None;
        state.given.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn a_picture_sits_in_the_middle_of_the_output() {
        let at = |picture, fit| place(picture, (1920, 1080), fit);
        assert_eq!(at((1280, 720), Fit::Contain), rect(0, 0, 1920, 1080));
        assert_eq!(at((1280, 800), Fit::Contain), rect(96, 0, 1728, 1080));
        assert_eq!(at((1280, 800), Fit::Cover), rect(0, -60, 1920, 1200));
        assert_eq!(at((1280, 800), Fit::Stretch), rect(0, 0, 1920, 1080));
        assert_eq!(
            place((1920, 1080), (3840, 2160), Fit::Contain),
            rect(0, 0, 3840, 2160)
        );
    }

    #[test]
    fn a_picture_comes_back_under_the_hosts_own_timestamp() {
        let sent = Sent::default();
        assert_eq!(sent.note(0), 1);
        let us: Vec<u64> = [1_000_001, 2_000_002, 3_000_003]
            .map(|ns| sent.note(ns))
            .to_vec();
        assert_eq!(sent.take(us[1]), Some(2_000_002), "to the nanosecond");
        assert_eq!(sent.take(us[0]), None, "passed over");
        assert_eq!(sent.queue().len(), 1);
        assert_eq!(sent.take(us[2]), Some(3_000_003));
    }

    #[test]
    fn the_display_waits_for_a_picture() {
        let plane = Plane::new((1920, 1080));
        assert!(!plane.wait(Duration::ZERO));
        for host_pts_ns in [1, 2] {
            plane.give(Picture {
                host_pts_ns,
                decoded_ns: 0,
            });
        }
        assert!(plane.wait(Duration::from_secs(5)));
        let taken: Vec<u64> = plane.take().iter().map(|p| p.host_pts_ns).collect();
        assert_eq!(taken, [1, 2]);
        assert!(!plane.wait(Duration::ZERO));
    }
}
