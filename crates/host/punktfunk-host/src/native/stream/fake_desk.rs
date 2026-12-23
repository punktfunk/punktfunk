//! The desk of a whole-session test: a picture with no compositor, and an encoder with no GPU.

use crate::capture::{CapturedFrame, Capturer};
use crate::encode::{EncodedFrame, Encoder, OpenParams};
use crate::vdisplay::{Compositor, DisplayKind, DisplayOwnership, VirtualDisplay, VirtualOutput};
use anyhow::Result;
use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

/// The size of the desk's picture, which the desk paints 120 times a second.
pub(in crate::native) const SIZE: (u32, u32) = (640, 360);
/// The name of its output, by which [`capture`] knows it.
const OUTPUT: &str = "fake-desk";

/// There is a desk to show.
pub(in crate::native) static UP: AtomicBool = AtomicBool::new(false);
/// Looks for the desk.
pub(in crate::native) static LOOKS: AtomicU32 = AtomicU32::new(0);
/// Captures of the desk that run now.
pub(in crate::native) static CAPTURES: AtomicU32 = AtomicU32::new(0);

thread_local! {
    /// This thread captured the desk last, so its next encoder is the desk's.
    static CAPTURED: Cell<bool> = const { Cell::new(false) };
}

/// The desk now, in place of [`pf_vdisplay::open_desk`].
pub(super) fn open() -> Option<Box<dyn VirtualDisplay>> {
    LOOKS.fetch_add(1, Ordering::SeqCst);
    UP.load(Ordering::SeqCst)
        .then(|| Box::new(Desk) as Box<dyn VirtualDisplay>)
}

struct Desk;

impl VirtualDisplay for Desk {
    fn kind(&self) -> DisplayKind {
        DisplayKind::Mirror(Compositor::Kwin)
    }

    fn ownership(&self) -> DisplayOwnership {
        DisplayOwnership::External
    }

    fn create(&mut self, _screen: &crate::vdisplay::Screen) -> Result<VirtualOutput> {
        anyhow::ensure!(UP.load(Ordering::SeqCst), "the desk is gone");
        let mut out = VirtualOutput::owned(1, Some((SIZE.0, SIZE.1, 120)), Box::new(()));
        out.ownership = DisplayOwnership::External;
        out.output_name = Some(OUTPUT.into());
        Ok(out)
    }
}

/// A capture of `out`, if it is the desk's.
pub(crate) fn capture(out: &VirtualOutput) -> Option<Box<dyn Capturer>> {
    let desk = out.output_name.as_deref() == Some(OUTPUT);
    CAPTURED.set(desk);
    desk.then(|| {
        CAPTURES.fetch_add(1, Ordering::SeqCst);
        Box::new(Capture) as Box<dyn Capturer>
    })
}

/// One first frame, and none after it. It is lost once the desk goes.
struct Capture;

impl Capturer for Capture {
    fn next_frame(&mut self, budget: pf_capture::FirstFrame) -> Result<CapturedFrame> {
        crate::capture::SyntheticCapturer::new(SIZE.0, SIZE.1, 60).next_frame(budget)
    }

    fn try_latest(&mut self) -> Result<Option<CapturedFrame>> {
        anyhow::ensure!(UP.load(Ordering::SeqCst), "the desk is gone");
        Ok(None)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        CAPTURES.fetch_sub(1, Ordering::SeqCst);
    }
}

/// The encoder of what this thread captured last: [`Numbers`] for the desk, else the host's.
pub(super) fn open_video(
    encoder: &crate::encode::Resolved,
    p: OpenParams,
) -> Result<Box<dyn Encoder>> {
    if !CAPTURED.get() {
        return crate::encode::open_video(encoder, p);
    }
    assert_eq!((p.hdr, p.bit_depth), (false, 8), "the desk is 8-bit sdr");
    Ok(Box::new(Numbers {
        bps: p.bitrate_bps,
        size: (p.width, p.height),
        fps: p.fps,
        aus: VecDeque::new(),
    }))
}

/// An encoder whose access units say how it runs: its rate in bits per second, then its width,
/// height and frame rate, as little-endian words of eight bytes.
struct Numbers {
    bps: u64,
    size: (u32, u32),
    fps: u32,
    aus: VecDeque<EncodedFrame>,
}

impl Encoder for Numbers {
    fn submit(&mut self, frame: &CapturedFrame) -> Result<()> {
        assert_eq!((frame.width, frame.height), SIZE, "the desk's own picture");
        let words = [
            self.bps,
            self.size.0.into(),
            self.size.1.into(),
            self.fps.into(),
        ];
        self.aus.push_back(EncodedFrame {
            data: words.iter().flat_map(|w| w.to_le_bytes()).collect(),
            pts_ns: frame.pts_ns,
            keyframe: true,
            recovery_anchor: false,
            recovery_point: false,
            recovery_close: false,
            chunk_aligned: false,
        });
        Ok(())
    }

    fn poll(&mut self) -> Result<Option<EncodedFrame>> {
        Ok(self.aus.pop_front())
    }

    fn reconfigure_bitrate(&mut self, bps: u64) -> bool {
        self.bps = bps;
        true
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}
