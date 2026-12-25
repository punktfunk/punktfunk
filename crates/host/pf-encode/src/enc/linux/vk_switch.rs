//! Which of its two sessions a cursor-blend stream encodes on. The EFC, the encode block's own
//! colour converter, cannot blend a pointer; the compute CSC can, on the shader cores a game
//! wants. So the stream runs on the EFC while no pointer is visible.
//!
//! The second session is built on a thread of its own and kept from then on. A switch reads out
//! the frames in flight and opens the other session on an IDR, so no frame waits for a Vulkan
//! device, and a pointer always finds a CSC session ready. The cost is the video memory of two.

use super::*;
use std::time::{Duration, Instant};

/// How long a CSC session must see no cursor before the stream moves to the EFC. A pointer that
/// blinks or hides for a moment must not cost an IDR each way.
pub(super) const EFC_AFTER_CURSORLESS: Duration = Duration::from_secs(2);

/// How long after a failed build the next one starts: a failure is mostly video memory, which
/// the game may free.
const BUILD_AGAIN: Duration = Duration::from_secs(30);

/// The session a cursor-blend stream is not encoding on.
pub(super) enum OtherSession {
    /// Not built. A build may start at `after`.
    Unbuilt {
        after: Instant,
    },
    Building(std::thread::JoinHandle<Result<Box<VulkanVideoEncoder>>>),
    /// Open, idle, and holding nothing of the capture.
    Ready(Box<VulkanVideoEncoder>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Stay,
    Build,
    Swap,
}

/// What the next frame does. A visible `cursor` wants the CSC at once; the EFC is wanted after
/// [`EFC_AFTER_CURSORLESS`] and kept until a cursor shows. The stream stays put until the
/// wanted session is `ready`, and on the EFC it keeps a CSC session ready ahead of the cursor.
fn step(on_efc: bool, cursor: bool, cursorless: Duration, ready: bool, may_build: bool) -> Step {
    let want_efc = !cursor && (on_efc || cursorless >= EFC_AFTER_CURSORLESS);
    let moves = want_efc != on_efc;
    match ready {
        true if moves => Step::Swap,
        false if may_build && (moves || on_efc) => Step::Build,
        _ => Step::Stay,
    }
}

impl VulkanVideoEncoder {
    /// Put a cursor-blend stream on the session this frame wants ([`step`]).
    pub(super) fn switch_for_cursor(&mut self, frame: &CapturedFrame) -> Result<()> {
        if !self.cursor_switch || self.reframe.is_some() {
            return Ok(());
        }
        let now = Instant::now();
        self.collect_build(now);
        let cursor = frame.cursor.as_ref().is_some_and(|c| c.visible);
        if cursor {
            self.cursorless_since = None;
        }
        let cursorless = match cursor {
            true => Duration::ZERO,
            false => now.duration_since(*self.cursorless_since.get_or_insert(now)),
        };
        let on_efc = self.rgb.is_some();
        let ready = matches!(self.other, OtherSession::Ready(_));
        let may_build = matches!(self.other, OtherSession::Unbuilt { after } if now >= after);
        match step(on_efc, cursor, cursorless, ready, may_build) {
            Step::Stay => Ok(()),
            Step::Build => {
                self.build_other(!on_efc, now);
                Ok(())
            }
            Step::Swap => self.swap_sessions(),
        }
    }

    /// Open the session on the EFC (`rgb`) or the CSC on its own thread. An encoder dropped
    /// meanwhile leaves the thread to close what it opened.
    fn build_other(&mut self, rgb: bool, now: Instant) {
        let spec = self.respec(rgb);
        let build = std::thread::Builder::new()
            .name("pf-vk-enc-open".into())
            .spawn(move || Self::open_opts_inner(spec).map(Box::new));
        self.other = match build {
            Ok(build) => OtherSession::Building(build),
            Err(e) => {
                tracing::warn!(error = %e, "vulkan-encode: session build thread did not start");
                OtherSession::Unbuilt {
                    after: now + BUILD_AGAIN,
                }
            }
        };
    }

    /// Take in a finished build. A mode the EFC probe refused opens on the CSC again, and the
    /// stream then stays on this session for good.
    fn collect_build(&mut self, now: Instant) {
        if !matches!(&self.other, OtherSession::Building(build) if build.is_finished()) {
            return;
        }
        let unbuilt = OtherSession::Unbuilt {
            after: now + BUILD_AGAIN,
        };
        let OtherSession::Building(build) = std::mem::replace(&mut self.other, unbuilt) else {
            return;
        };
        let built = build
            .join()
            .unwrap_or_else(|_| Err(anyhow::anyhow!("the build thread panicked")));
        match built {
            Ok(next) if next.rgb.is_some() != self.rgb.is_some() => {
                self.other = OtherSession::Ready(next);
            }
            Ok(_) => self.cursor_switch = false,
            Err(e) => tracing::warn!(
                error = %format!("{e:#}"),
                retry_s = BUILD_AGAIN.as_secs(),
                "vulkan-encode: second session for the cursor switch did not open"
            ),
        }
    }

    /// Continue the stream on the other session and keep this one in its place. Frames in flight
    /// are read out first, so their access units keep their order; the next frame is an IDR.
    fn swap_sessions(&mut self) -> Result<()> {
        let t0 = Instant::now();
        self.flush()?;
        let unbuilt = OtherSession::Unbuilt { after: t0 };
        let mut next = match std::mem::replace(&mut self.other, unbuilt) {
            OtherSession::Ready(next) => next,
            other => {
                self.other = other;
                return Ok(());
            }
        };
        let rate = self.pending_bitrate.unwrap_or(self.bitrate);
        next.pending_bitrate = (rate != next.bitrate).then_some(rate);
        next.pending = std::mem::take(&mut self.pending);
        next.auto_wire = self.auto_wire;
        next.hdr_meta = self.hdr_meta;
        next.pipelined = self.pipelined;
        next.au_wake = self.au_wake.clone();
        next.wave_heals = self.wave_heals;
        next.reference_floor = self.reference_floor;
        next.confirmed = self.confirmed;
        next.kept = Default::default();
        next.cursorless_since = None;
        next.cursor_switch = true;
        next.restart_stream();
        self.park();
        std::mem::swap(self, &mut *next);
        self.other = OtherSession::Ready(next);
        tracing::info!(
            efc = self.rgb.is_some(),
            cost_ms = t0.elapsed().as_millis() as u64,
            "vulkan-encode: {} — switched the session, one IDR",
            if self.rgb.is_some() {
                "no cursor to blend, moving to the EFC"
            } else {
                "a cursor to blend, moving to the compute CSC"
            }
        );
        Ok(())
    }

    /// Give back what an idle session holds of the capture: a producer that frees its buffers
    /// may hand out their inode numbers again, and the caches key on those.
    fn park(&mut self) {
        // SAFETY: this encoder's own device under `&mut self`, idle before its caches free the
        // imports they own; every submitted frame was read out before the call.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.import_cache.clear(&self.device);
            self.words.clear(&self.device);
        }
        for f in &mut self.frames {
            f.src_hold = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame never waits for a build, a cursor moves the stream as soon as a CSC session is
    /// ready, and a cursor that hides for a moment moves nothing.
    #[test]
    fn the_stream_moves_only_onto_a_session_that_is_ready() {
        const CSC: bool = false;
        const EFC: bool = true;
        let calm = EFC_AFTER_CURSORLESS;
        let moment = calm / 2;
        // On, cursor, cursorless for, ready, may build.
        let rows = [
            ((CSC, true, Duration::ZERO, true, true), Step::Stay),
            ((CSC, false, moment, true, true), Step::Stay),
            ((CSC, false, calm, false, true), Step::Build),
            // Building, or waiting after a failed build.
            ((CSC, false, calm, false, false), Step::Stay),
            ((CSC, false, calm, true, false), Step::Swap),
            ((CSC, true, Duration::ZERO, false, true), Step::Stay),
            ((EFC, false, moment, true, true), Step::Stay),
            ((EFC, false, calm, true, true), Step::Stay),
            ((EFC, true, Duration::ZERO, true, false), Step::Swap),
            // The EFC without a CSC session beside it: one is built before a pointer needs it.
            ((EFC, false, moment, false, true), Step::Build),
            ((EFC, true, Duration::ZERO, false, true), Step::Build),
            ((EFC, true, Duration::ZERO, false, false), Step::Stay),
        ];
        for ((on, cursor, cursorless, ready, may_build), want) in rows {
            assert_eq!(
                step(on, cursor, cursorless, ready, may_build),
                want,
                "on_efc={on} cursor={cursor} cursorless={cursorless:?} ready={ready} \
                 may_build={may_build}"
            );
        }
    }
}
